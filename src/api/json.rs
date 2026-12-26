use std::{borrow::Cow, fmt::Formatter, mem::replace};

use anyhow::{Result, anyhow};
use serde::de::{DeserializeSeed, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};

use super::pool::{Text, empty_str, intern, intern_list, intern_round};
use super::{Album, Artist, Data, Genre, Playlist, Rg, Song};

pub const PARAGRAPHS: fn(char) -> bool =
    |c| matches!(c, '\u{1c}'..='\u{1e}' | '\u{85}' | '\u{2029}');

fn clean(s: &str) -> Option<String> {
    (!s.bytes().all(|b| (0x20..0x7f).contains(&b)) && s.contains(PARAGRAPHS))
        .then(|| s.replace(PARAGRAPHS, " "))
}

fn join_artists<'a>(artist: &str, names: impl Iterator<Item = &'a str> + Clone) -> Option<String> {
    let same = |sep| {
        names.clone().enumerate().try_fold(artist, |r, (i, n)| {
            (if i == 0 { Some(r) } else { r.strip_prefix(sep) })?.strip_prefix(n)
        }) == Some("")
    };
    let seps = ["/", " / ", "; ", ";", " \u{2022} "];
    seps.into_iter()
        .any(same)
        .then(|| names.collect::<Vec<_>>().join(", "))
}

fn normalize(value: &mut Value) {
    let map = match value {
        Value::Array(items) => return items.iter_mut().for_each(normalize),
        Value::Object(map) => map,
        Value::String(s) => return clean(s).into_iter().for_each(|c| *s = c),
        _ => return,
    };
    fn text<'a>(m: &'a Map<String, Value>, k: &str) -> Option<&'a str> {
        m.get(k)?.as_str()
    }
    map.retain(|_, v| !v.is_null());
    let is_dir = map.get("isDir") == Some(&Value::Bool(true));
    if !is_dir {
        if let Some(Value::Object(mut roles)) = map.remove("participants") {
            for (r, k) in [("artist", "artists"), ("albumartist", "albumArtists")] {
                map.extend(roles.remove(r).map(|v| (k.into(), v)));
            }
        }
        let non_empty = |v: &&Value| v.as_array().is_none_or(|a| !a.is_empty());
        match (map.get("artists").filter(non_empty), text(map, "artist")) {
            (None, Some(name)) if !name.is_empty() => {
                let id = text(map, "artistId").unwrap_or_default();
                map.insert("artists".into(), json!([{"id": id, "name": name}]));
            }
            (Some(Value::Array(all)), Some(artist)) if all.len() > 1 => {
                let names = all.iter().filter_map(|a| a["name"].as_str());
                if let Some(joined) = join_artists(artist, names) {
                    map.insert("artist".into(), joined.into());
                }
            }
            _ => {}
        }
        if let Some(Value::Object(gain)) = map.remove("replayGain") {
            map.extend(gain);
        }
        let mut tags = map.remove("tags").unwrap_or_default();
        if let Some(types) = tags.get_mut("releasetype").map(Value::take).or_else(|| {
            let types = text(map, "mbzAlbumType")?.split(['/', ';', ',']);
            Some(types.map(|t| Value::from(t.trim())).collect())
        }) {
            map.entry("releaseTypes").or_insert(types);
        }
        let labels = tags.get_mut("recordlabel").map(Value::take).or_else(|| {
            let list = map.remove("recordLabels")?;
            let list = list.as_array()?.iter();
            Some(list.filter_map(|l| l.get("name").cloned()).collect())
        });
        map.extend(labels.map(|l| ("labels".into(), l)));
        if let Some(Value::Object(date)) = map.get("releaseDate") {
            let part = |(k, w)| Some(format!("{:0w$}", date.get(k)?.as_u64().filter(|&n| n > 0)?));
            let ymd = [("year", 4), ("month", 2), ("day", 2)].into_iter();
            let known: Vec<_> = ymd.map_while(part).collect();
            map.insert("releaseDate".into(), known.join("-").into());
        }
        if let Some(starred) = map.get_mut("starred").filter(|s| !s.is_boolean()) {
            let on = starred.as_str().is_some_and(|at| !at.is_empty());
            let at = replace(starred, on.into());
            map.entry("starredAt").or_insert(at);
        }
        if let Some(Value::Array(lines)) = map.get_mut("line") {
            let pair = |l: &mut Value| *l = json!([l["start"], l["value"].as_str().unwrap_or("")]);
            lines.iter_mut().filter(|l| l.is_object()).for_each(pair);
        }
    }
    const ALIASES: [(&str, &str); 12] = [
        ("artist", "albumArtist"),
        ("artistId", "albumArtistId"),
        ("year", "maxYear"),
        ("compilation", "isCompilation"),
        ("created", "createdAt"),
        ("owner", "ownerName"),
        ("changed", "updatedAt"),
        ("name", "value"),
        ("trackGain", "rgTrackGain"),
        ("albumGain", "rgAlbumGain"),
        ("trackPeak", "rgTrackPeak"),
        ("albumPeak", "rgAlbumPeak"),
    ];
    for (primary, alias) in ALIASES {
        if let Some(alt) = map.remove(alias)
            && map
                .get(primary)
                .is_none_or(|v| v.as_str().is_some_and(str::is_empty))
        {
            map.insert(primary.into(), alt);
        }
    }
    let (art, hash) = (map.remove("coverArt"), map.remove("imageHash"));
    let [a, h] = [&art, &hash].map(|v| v.as_ref().and_then(Value::as_str).map(Cow::Borrowed));
    let no = map.get("hasCoverArt") == Some(&Value::Bool(false));
    let cov = Cover([map.contains_key("cover").then_some("".into()), a, h], no);
    let id = text(map, "id").unwrap_or("");
    let al = text(map, "albumId").unwrap_or("");
    if let Some(c) = cov.resolve(id, al, is_dir, false) {
        map.insert("cover".into(), c.into_owned().into());
    }
    let children = map.iter_mut().filter(|(k, _)| *k != "rules");
    children.for_each(|(_, v)| normalize(v));
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Loose<'a> {
    #[serde(borrow)]
    Str(Cow<'a, str>),
    Bool(bool),
    Any(IgnoredAny),
}

fn clean_cow<'a>(Text(s): Text<'a>) -> Cow<'a, str> {
    clean(&s).map_or(s, Cow::Owned)
}

fn put_str<'de, A: MapAccess<'de>, T: From<Cow<'de, str>>>(
    map: &mut A,
    dst: &mut T,
) -> Result<(), A::Error> {
    if let Some(t) = map.next_value::<Option<Text<'de>>>()? {
        *dst = clean_cow(t).into();
    }
    Ok(())
}

fn put_pool<'de, A: MapAccess<'de>>(map: &mut A, dst: &mut super::Id) -> Result<(), A::Error> {
    let mut s = None::<Cow<'de, str>>;
    put_str(map, &mut s)?;
    s.into_iter().for_each(|v| *dst = intern(&v));
    Ok(())
}

fn read<'de, A: MapAccess<'de>, T: Deserialize<'de>>(m: &mut A, d: &mut T) -> Result<(), A::Error> {
    if let Some(v) = m.next_value::<Option<T>>()? {
        *d = v;
    }
    Ok(())
}

fn read_star<'de, A: MapAccess<'de>>(
    map: &mut A,
    on: &mut bool,
) -> Result<Option<Cow<'de, str>>, A::Error> {
    match map.next_value::<Option<Loose<'de>>>()? {
        Some(Loose::Bool(v)) => Ok((*on = v, None).1),
        Some(Loose::Str(s)) => {
            *on = !s.is_empty();
            Ok(Some(clean(&s).map_or(s, Cow::Owned)))
        }
        Some(Loose::Any(_)) => Err(A::Error::custom("expected bool or string")),
        None => Ok(None),
    }
}

#[derive(Default)]
struct Cover<'a>([Option<Cow<'a, str>>; 3], bool);

impl<'a> Cover<'a> {
    fn take<A: MapAccess<'a>>(&mut self, key: &str, map: &mut A) -> Result<bool, A::Error> {
        match key {
            "cover" => put_str(map, &mut self.0[0])?,
            "coverArt" => put_str(map, &mut self.0[1])?,
            "imageHash" => put_str(map, &mut self.0[2])?,
            "hasCoverArt" => self.1 = map.next_value::<Option<bool>>()?.map_or(self.1, |v| !v),
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn resolve(self, id: &'a str, al: &'a str, dir: bool, keep: bool) -> Option<Cow<'a, str>> {
        let ([prev, a, hash], own) = (self.0, !self.1);
        let album = !al.is_empty() && !dir && a.as_deref().is_none_or(|c| c.starts_with("mf-"));
        let owner = crate::theme::either(own && !album, id, al);
        let fb = (prev.is_none() && !owner.is_empty()).then_some(Cow::Borrowed(owner));
        let Some(base) = a.filter(|c| !album && !c.is_empty()).or(fb) else {
            return keep.then_some(prev).flatten();
        };
        if let Some(h) = hash.filter(|_| !(album && own)) {
            return Some(format!("{base}#{h}").into());
        }
        let fixed = match base.split_once('-') {
            Some(("dc", r)) => r.split(':').next().map(str::to_owned),
            Some(("al" | "ar" | "mf" | "pl", r)) => {
                r.rsplit_once('_').map(|(i, h)| format!("{i}#{h}"))
            }
            _ => None,
        };
        Some(fixed.map_or(base, Cow::Owned))
    }
}

impl<'de> Deserialize<'de> for Artist {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_map(Self::default())
    }
}

impl<'de> Visitor<'de> for Artist {
    type Value = Self;
    fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
        f.write_str("artist")
    }
    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Self, A::Error> {
        let mut cov = Cover::default();
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            if cov.take(&key, &mut map)? {
                continue;
            }
            match &*key {
                "id" => put_pool(&mut map, &mut self.id)?,
                "name" => put_pool(&mut map, &mut self.name)?,
                "albumCount" => read(&mut map, &mut self.album_count)?,
                "songCount" => read(&mut map, &mut self.song_count)?,
                "playCount" => read(&mut map, &mut self.play_count)?,
                "starred" => _ = read_star(&mut map, &mut self.starred)?,
                "musicBrainzId" | "mbzArtistId" => put_str(&mut map, &mut self.music_brainz_id)?,
                _ => _ = map.next_value::<IgnoredAny>()?,
            }
        }
        let c = cov.resolve(&self.id, "", false, true);
        self.cover = intern_round(c.as_deref().unwrap_or(""));
        Ok(self)
    }
}

#[derive(Default, Deserialize)]
pub(super) struct Group {
    #[serde(default)]
    pub(super) artist: Option<Vec<Artist>>,
    #[serde(default)]
    albumartist: Option<Vec<Artist>>,
}

struct CleanStr(String);

impl<'de> Deserialize<'de> for CleanStr {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Self(clean_cow(Text::deserialize(d)?).into_owned()))
    }
}

#[derive(Deserialize)]
struct RawGenre {
    #[serde(default)]
    name: Option<CleanStr>,
    #[serde(default)]
    value: Option<CleanStr>,
}

#[derive(Default, Deserialize)]
struct AlbumTags {
    #[serde(default)]
    releasetype: Option<Vec<CleanStr>>,
    #[serde(default)]
    recordlabel: Option<Vec<CleanStr>>,
}

#[derive(Deserialize)]
struct Named {
    #[serde(default)]
    name: Option<CleanStr>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ReleaseDate<'a> {
    #[serde(borrow)]
    Str(Text<'a>),
    Obj {
        #[serde(default)]
        year: Option<u64>,
        #[serde(default)]
        month: Option<u64>,
        #[serde(default)]
        day: Option<u64>,
    },
}

fn fix_artists(artists: &mut Vec<Artist>, artist: &str, artist_id: &str) -> Option<String> {
    if artist.is_empty() {
        return None;
    }
    if artists.is_empty() {
        let cover = Cover::default().resolve(artist_id, "", false, false);
        artists.push(Artist {
            id: intern(artist_id),
            name: intern(artist),
            cover: intern_round(cover.as_deref().unwrap_or("")),
            ..Default::default()
        });
        None
    } else if artists.len() > 1 {
        join_artists(artist, artists.iter().map(|a| &*a.name))
    } else {
        None
    }
}

struct StreamAlbum(Album);

impl<'de> Deserialize<'de> for StreamAlbum {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_map(Self(Album::default()))
    }
}

impl<'de> Visitor<'de> for StreamAlbum {
    type Value = Self;
    fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
        f.write_str("album")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self, A::Error> {
        let (mut a, mut cov) = (self.0, Cover::default());
        let (mut artist, mut album_artist) = (None::<Cow<'de, str>>, None::<Cow<'de, str>>);
        let (mut artist_id, mut album_artist_id) = (None::<Cow<'de, str>>, None::<Cow<'de, str>>);
        let (mut created, mut created_at) = (None::<Cow<'de, str>>, None::<Cow<'de, str>>);
        let (mut year, mut max_year) = (None::<u32>, None::<u32>);
        let (mut compilation, mut is_compilation) = (None::<bool>, None::<bool>);
        let (mut mbz_type, mut tags) = (None::<Cow<'de, str>>, AlbumTags::default());
        let (mut release_types, mut labels) = (None::<Vec<CleanStr>>, None::<Vec<CleanStr>>);
        let (mut record_labels, mut genres) = (None::<Vec<Named>>, Vec::<RawGenre>::new());
        let (mut artists, mut album_artists) = (Vec::<Artist>::new(), Vec::<Artist>::new());
        let mut parts = Group::default();
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            if cov.take(&key, &mut map)? {
                continue;
            }
            match &*key {
                "id" => put_pool(&mut map, &mut a.id)?,
                "name" => put_pool(&mut map, &mut a.name)?,
                "artist" => put_str(&mut map, &mut artist)?,
                "albumArtist" => put_str(&mut map, &mut album_artist)?,
                "artistId" => put_str(&mut map, &mut artist_id)?,
                "albumArtistId" => put_str(&mut map, &mut album_artist_id)?,
                "year" => read(&mut map, &mut year)?,
                "maxYear" => read(&mut map, &mut max_year)?,
                "songCount" => read(&mut map, &mut a.song_count)?,
                "duration" => read(&mut map, &mut a.duration)?,
                "playCount" => read(&mut map, &mut a.play_count)?,
                "starred" => _ = read_star(&mut map, &mut a.starred)?,
                "compilation" => read(&mut map, &mut compilation)?,
                "isCompilation" => read(&mut map, &mut is_compilation)?,
                "releaseTypes" => read(&mut map, &mut release_types)?,
                "mbzAlbumType" => put_str(&mut map, &mut mbz_type)?,
                "tags" => read(&mut map, &mut tags)?,
                "labels" => read(&mut map, &mut labels)?,
                "recordLabels" => read(&mut map, &mut record_labels)?,
                "releaseDate" => {
                    if let Some(d) = map.next_value::<Option<ReleaseDate<'de>>>()? {
                        let s = match d {
                            ReleaseDate::Str(t) => clean_cow(t),
                            ReleaseDate::Obj { year, month, day } => {
                                let parts = [year, month, day].into_iter().zip([4, 2, 2]);
                                let ymd: Vec<_> = parts
                                    .map_while(|(n, w)| {
                                        Some(format!("{:0w$}", n.filter(|&v| v > 0)?))
                                    })
                                    .collect();
                                Cow::Owned(ymd.join("-"))
                            }
                        };
                        a.release_date = intern(&s);
                    }
                }
                "created" => put_str(&mut map, &mut created)?,
                "createdAt" => put_str(&mut map, &mut created_at)?,
                "genre" => put_pool(&mut map, &mut a.genre)?,
                "genres" => read(&mut map, &mut genres)?,
                "artists" => read(&mut map, &mut artists)?,
                "albumArtists" => read(&mut map, &mut album_artists)?,
                "participants" => read(&mut map, &mut parts)?,
                _ => _ = map.next_value::<IgnoredAny>()?,
            }
        }
        let mut artists = parts.artist.unwrap_or(artists);
        let album_artists = parts.albumartist.unwrap_or(album_artists);
        if let Some(j) = fix_artists(
            &mut artists,
            artist.as_deref().unwrap_or(""),
            artist_id.as_deref().unwrap_or(""),
        ) {
            artist = Some(Cow::Owned(j));
        }
        let pick = |p: Option<Cow<'de, str>>, alt: Option<Cow<'de, str>>| {
            intern(p.filter(|s| !s.is_empty()).or(alt).as_deref().unwrap_or(""))
        };
        let unwrap = |v: Vec<CleanStr>| v.into_iter().map(|s| s.0).collect::<Vec<_>>();
        a.artist = pick(artist, album_artist);
        a.artist_id = pick(artist_id, album_artist_id);
        a.created = pick(created, created_at);
        a.year = year.or(max_year).unwrap_or(0);
        a.compilation = compilation.or(is_compilation).unwrap_or(false);
        a.release_types = release_types
            .or(tags.releasetype)
            .map(unwrap)
            .or_else(|| {
                let s = mbz_type?;
                Some(s.split(['/', ';', ',']).map(|t| t.trim().into()).collect())
            })
            .unwrap_or_default();
        a.labels = tags
            .recordlabel
            .map(unwrap)
            .or_else(|| {
                let list = record_labels?;
                Some(
                    list.into_iter()
                        .filter_map(|l| l.name.map(|s| s.0))
                        .collect(),
                )
            })
            .or_else(|| labels.map(unwrap))
            .unwrap_or_default();
        a.genres = genres
            .into_iter()
            .map(|g| Genre {
                name: g
                    .name
                    .map(|s| s.0)
                    .filter(|s| !s.is_empty())
                    .or_else(|| g.value.map(|s| s.0))
                    .unwrap_or_default(),
            })
            .collect();
        a.artists = intern_list(artists);
        a.album_artists = intern_list(album_artists);
        let c = cov.resolve(&a.id, "", false, true);
        a.cover = intern(c.as_deref().unwrap_or(""));
        Ok(Self(a))
    }
}

impl<'de> Deserialize<'de> for Song {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_map(Self::default())
    }
}

impl<'de> Visitor<'de> for Song {
    type Value = Self;
    fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
        f.write_str("song")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self, A::Error> {
        let (mut s, mut cov) = (self, Cover::default());
        let (mut stream_url, mut radio_name, mut explicit_status) = (None, None, None);
        let (mut starred_at, mut star_str, mut rg_nested) = (None, None, None::<Rg>);
        let (mut artists, mut parts) = (Vec::<Artist>::new(), Group::default());
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            if cov.take(&key, &mut map)? {
                continue;
            }
            match &*key {
                "id" => put_str(&mut map, &mut s.id)?,
                "title" => put_str(&mut map, &mut s.title)?,
                "name" => put_str(&mut map, &mut radio_name)?,
                "track" | "trackNumber" => read(&mut map, &mut s.track)?,
                "discNumber" => read(&mut map, &mut s.disc)?,
                "duration" => read(&mut map, &mut s.duration)?,
                "album" => put_pool(&mut map, &mut s.album)?,
                "albumId" => put_pool(&mut map, &mut s.album_id)?,
                "artist" => put_pool(&mut map, &mut s.artist)?,
                "artistId" => put_pool(&mut map, &mut s.artist_id)?,
                "genre" => put_pool(&mut map, &mut s.genre)?,
                "year" => read(&mut map, &mut s.year)?,
                "samplingRate" | "sampleRate" => read(&mut map, &mut s.sampling_rate)?,
                "bitRate" => read(&mut map, &mut s.bit_rate)?,
                "suffix" => put_pool(&mut map, &mut s.suffix)?,
                "playCount" => read(&mut map, &mut s.play_count)?,
                "userRating" | "rating" => read(&mut map, &mut s.user_rating)?,
                "starred" => star_str = read_star(&mut map, &mut s.starred)?.or(star_str),
                "starredAt" => put_str(&mut map, &mut starred_at)?,
                "created" | "createdAt" => put_pool(&mut map, &mut s.created)?,
                "isDir" => read(&mut map, &mut s.is_dir)?,
                "explicit" => read(&mut map, &mut s.explicit)?,
                "explicitStatus" => put_str(&mut map, &mut explicit_status)?,
                "artists" => read(&mut map, &mut artists)?,
                "participants" => read(&mut map, &mut parts)?,
                "streamUrl" => put_str(&mut map, &mut stream_url)?,
                "url" => put_str(&mut map, &mut s.url)?,
                "replayGain" => read(&mut map, &mut rg_nested)?,
                "trackGain" | "rgTrackGain" => s.rg.set(0, map.next_value()?),
                "albumGain" | "rgAlbumGain" => s.rg.set(1, map.next_value()?),
                "trackPeak" | "rgTrackPeak" => s.rg.set(2, map.next_value()?),
                "albumPeak" | "rgAlbumPeak" => s.rg.set(3, map.next_value()?),
                _ => _ = map.next_value::<IgnoredAny>()?,
            }
        }
        let parts = parts.artist.filter(|a| !s.is_dir && !a.is_empty());
        let mut artists = parts.unwrap_or(artists);
        if let Some(at) = starred_at.or(star_str.filter(|_| !s.is_dir)) {
            s.starred_at = if at.is_empty() {
                empty_str()
            } else {
                at.into()
            };
        }
        if let Some(u) = stream_url {
            s.url = u.into();
            if let Some(name) = radio_name.filter(|_| !s.is_dir) {
                (s.title, cov.0[0]) = (name.into(), Some("".into()));
            }
        }
        if !s.is_dir {
            if let Some(j) = fix_artists(&mut artists, &s.artist, &s.artist_id) {
                s.artist = intern(&j);
            }
            s.explicit = explicit_status.map_or(s.explicit, |e| e.starts_with('e'));
            if let Some(n) = rg_nested {
                s.rg = n.or(s.rg);
            }
        }
        s.artists = intern_list(artists);
        let c = cov.resolve(&s.id, &s.album_id, s.is_dir, true);
        s.cover = intern(c.as_deref().unwrap_or(""));
        Ok(s)
    }
}

pub(super) fn check_status(response: &Value) -> Result<()> {
    if response["status"] != "failed" {
        return Ok(());
    }
    let (error, code) = (&response["error"], &response["error"]["code"]);
    let message = match code.as_u64() {
        Some(40) => "Wrong username or password.",
        Some(41) => "The server does not allow token authentication.",
        Some(50) => "You do not have permission for this action.",
        _ => error["message"].as_str().unwrap_or("Unknown error."),
    };
    let text = format!("The server reported error {code}: {message}");
    Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, text).into())
}

pub fn server_error(text: String) -> String {
    let body: Value = serde_json::from_str(&text).unwrap_or_default();
    let err = check_status(&body["subsonic-response"]).err();
    err.map_or(text, |e| e.to_string())
}

fn opt_str<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    match Loose::deserialize(d)? {
        Loose::Str(s) => Ok(Some(clean(&s).unwrap_or_else(|| s.into_owned()))),
        _ => Ok(None),
    }
}

#[derive(Default, Deserialize)]
pub(crate) struct LyricsRow {
    #[serde(default, deserialize_with = "opt_str")]
    pub(crate) id: Option<String>,
    #[serde(default, deserialize_with = "opt_str")]
    pub(crate) lyrics: Option<String>,
}

pub(crate) trait StreamRow: Sized {
    fn next_row<'de, A: SeqAccess<'de>>(seq: &mut A) -> Result<Option<Self>, A::Error>;
}

macro_rules! stream_rows {
    ($($($t:ty),+ => |$s:ident| $e:expr;)+) => {
        $($(impl StreamRow for $t {
            fn next_row<'de, A: SeqAccess<'de>>($s: &mut A) -> Result<Option<Self>, A::Error> { $e }
        })+)+
    };
}

stream_rows! {
    Song, Artist, LyricsRow, Option<Group> => |s| s.next_element();
    Album => |s| Ok(s.next_element::<StreamAlbum>()?.map(|a| a.0));
    Playlist, Value => |s| {
        let Some(mut row) = s.next_element()? else { return Ok(None) };
        normalize(&mut row);
        serde_json::from_value(row).map(Some).map_err(A::Error::custom)
    };
}

struct Rows<'a, T>(&'a [&'a str], &'a mut (Value, Vec<T>), &'a mut Value);

impl<'de, T: StreamRow> DeserializeSeed<'de> for Rows<'_, T> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de, T: StreamRow> Visitor<'de> for Rows<'_, T> {
    type Value = ();
    fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
        f.write_str(["an object", "a list"][usize::from(self.0.is_empty())])
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let [field, rest @ ..] = self.0 else {
            return Err(A::Error::custom("Expected a list."));
        };
        let (mut found, err) = (false, A::Error::custom);
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            match (&*key == *field, rest.len()) {
                (true, _) if replace(&mut found, true) => {
                    return Err(err("The server repeated a field."));
                }
                (true, _) => map.next_value_seed(Rows(rest, &mut *self.1, &mut *self.2))?,
                (_, 0) => self.1.0[key.into_owned()] = map.next_value()?,
                (_, 1) if matches!(&*key, "status" | "error") => {
                    self.2[key.into_owned()] = map.next_value()?;
                }
                _ => _ = map.next_value::<IgnoredAny>()?,
            }
        }
        (rest.len() != 2 || found)
            .then_some(())
            .ok_or_else(|| err("The server response is missing."))
    }
    fn visit_unit<E: Error>(self) -> Result<(), E> {
        (self.0.len() < 2)
            .then_some(())
            .ok_or_else(|| E::custom("Expected a server response."))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        if !self.0.is_empty() {
            return Err(A::Error::custom("Expected an object."));
        }
        while let Some(row) = T::next_row(&mut seq)? {
            self.1.1.push(row);
        }
        Ok(())
    }
}

fn unexpected(e: serde_json::Error) -> anyhow::Error {
    anyhow!("The server returned an unexpected response: {e}")
}

pub(crate) fn rows<T: StreamRow>(body: &[u8], path: &[&str]) -> Result<(Value, Vec<T>)> {
    let mut de = serde_json::Deserializer::from_slice(body);
    let (mut found, mut status) = ((Value::Null, Vec::new()), Value::Null);
    let read = Rows(path, &mut found, &mut status).deserialize(&mut de);
    check_status(&status)?;
    read.and_then(|()| de.end()).map_err(unexpected)?;
    if found.1.capacity() - found.1.len() >= 64 {
        found.1.shrink_to_fit();
    }
    Ok(found)
}

pub fn parse<T: Data>(mut value: Value) -> Result<T> {
    normalize(&mut value);
    let value = serde_json::from_value::<Option<T>>(value).map_err(unexpected)?;
    Ok(value.unwrap_or_default())
}
