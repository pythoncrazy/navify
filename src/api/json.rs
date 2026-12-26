use std::{any::TypeId, borrow::Cow, cell::Cell, fmt::Formatter, mem::replace, sync::Arc};

use anyhow::{Result, anyhow};
use serde::de::{DeserializeSeed, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use super::pool::{Text, empty_str, intern, intern_list, intern_round};
use super::{Album, Artist, Data, Genre, Id, Playlist, Rg, Song};

thread_local! {
    static NATIVE: Cell<bool> = const { Cell::new(true) };
}

fn is_native() -> bool {
    NATIVE.with(Cell::get)
}

pub(crate) fn with_native<T>(native: bool, f: impl FnOnce() -> T) -> T {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            NATIVE.with(|n| n.set(self.0));
        }
    }
    let _reset = Reset(NATIVE.with(|n| n.replace(native)));
    f()
}

pub const PARAGRAPHS: fn(char) -> bool =
    |c| matches!(c, '\u{1c}'..='\u{1e}' | '\u{85}' | '\u{2029}');

fn clean(s: &str) -> Option<String> {
    (!s.bytes().all(|b| (0x20..0x7f).contains(&b)) && s.contains(PARAGRAPHS))
        .then(|| s.replace(PARAGRAPHS, " "))
}

fn clean_cow(s: Cow<'_, str>) -> Cow<'_, str> {
    clean(&s).map_or(s, Cow::Owned)
}

fn join_artists<'a>(artist: &str, names: impl Iterator<Item = &'a str> + Clone) -> Option<String> {
    let same = |sep| {
        names.clone().enumerate().try_fold(artist, |r, (i, n)| {
            (if i == 0 { Some(r) } else { r.strip_prefix(sep) })?.strip_prefix(n)
        }) == Some("")
    };
    ["/", " / ", "; ", ";", " \u{2022} "]
        .into_iter()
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
    map.retain(|_, v| !v.is_null());
    if map.get("isDir") != Some(&Value::Bool(true)) {
        if let (Some(Value::Array(all)), Some(artist)) = (
            map.get("artists"),
            map.get("artist").and_then(Value::as_str),
        ) && all.len() > 1
            && let Some(joined) =
                join_artists(artist, all.iter().filter_map(|a| a["name"].as_str()))
        {
            map.insert("artist".into(), joined.into());
        }
        if let Some(Value::Object(gain)) = map.remove("replayGain") {
            map.extend(gain);
        }
    }
    if let Some(alt) = map.remove("createdAt")
        && map
            .get("created")
            .is_none_or(|v| v.as_str().is_some_and(str::is_empty))
    {
        map.insert("created".into(), alt);
    }
    map.iter_mut()
        .filter(|(k, _)| *k != "rules")
        .for_each(|(_, v)| normalize(v));
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Loose<'a> {
    #[serde(borrow)]
    Str(Cow<'a, str>),
    Bool(bool),
    Any(IgnoredAny),
}

fn put_str<'de, A: MapAccess<'de>, T: From<Cow<'de, str>>>(
    map: &mut A,
    dst: &mut T,
) -> Result<(), A::Error> {
    if let Some(Text(s)) = map.next_value::<Option<Text<'de>>>()? {
        *dst = clean_cow(s).into();
    }
    Ok(())
}

fn put_pool<'de, A: MapAccess<'de>>(map: &mut A, dst: &mut Id) -> Result<(), A::Error> {
    if let Some(Text(s)) = map.next_value::<Option<Text<'de>>>()? {
        *dst = intern(&clean_cow(s));
    }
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
            Ok(Some(clean_cow(s)))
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
        let ([prev, a, hash], own, native) = (self.0, !self.1, is_native());
        let album = !al.is_empty()
            && !dir
            && a.as_deref()
                .is_none_or(|c| c.is_empty() || (native && c.starts_with("mf-")));
        let owner = crate::theme::either(own && !album, id, al);
        let fb = (prev.is_none() && !owner.is_empty()).then_some(Cow::Borrowed(owner));
        let Some(base) = a.filter(|c| !album && !c.is_empty()).or(fb) else {
            return keep.then_some(prev).flatten();
        };
        if let Some(h) = hash.filter(|_| !(album && own)) {
            return Some(format!("{base}#{h}").into());
        }
        let fixed = native.then(|| match base.split_once('-') {
            Some(("dc", r)) => r.split(':').next().map(str::to_owned),
            Some(("al" | "ar" | "mf" | "pl", r)) => {
                r.rsplit_once('_').map(|(i, h)| format!("{i}#{h}"))
            }
            _ => None,
        });
        Some(fixed.flatten().map_or(base, Cow::Owned))
    }

    fn intern(self, id: &'a str, al: &'a str, dir: bool, round: bool) -> Id {
        let c = self.resolve(id, al, dir, true);
        let c = c.as_deref().unwrap_or("");
        if round { intern_round(c) } else { intern(c) }
    }
}

fn walk_map<'de, A: MapAccess<'de>>(
    map: &mut A,
    mut on_field: impl FnMut(&str, &mut A) -> Result<bool, A::Error>,
) -> Result<Cover<'de>, A::Error> {
    let mut cov = Cover::default();
    while let Some(key) = map.next_key::<Cow<'de, str>>()? {
        if !cov.take(&key, map)? && !on_field(&key, map)? {
            map.next_value::<IgnoredAny>()?;
        }
    }
    Ok(cov)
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
        let cov = walk_map(&mut map, |key, map| {
            match key {
                "id" => put_pool(map, &mut self.id)?,
                "name" => put_pool(map, &mut self.name)?,
                "albumCount" => read(map, &mut self.album_count)?,
                "songCount" => read(map, &mut self.song_count)?,
                "playCount" => read(map, &mut self.play_count)?,
                "starred" => _ = read_star(map, &mut self.starred)?,
                "musicBrainzId" | "mbzArtistId" => put_str(map, &mut self.music_brainz_id)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        self.cover = cov.intern(&self.id, "", false, true);
        Ok(self)
    }
}

#[derive(Deserialize)]
struct SharedArtists(#[serde(deserialize_with = "super::pool::shared_list")] Arc<[Artist]>);

#[derive(Default, Deserialize)]
pub(super) struct Group {
    pub(super) artist: Option<Vec<Artist>>,
    albumartist: Option<SharedArtists>,
}

#[derive(Deserialize)]
struct Named {
    name: Option<String>,
    value: Option<String>,
}

impl From<Named> for Genre {
    fn from(g: Named) -> Self {
        let s = g
            .name
            .filter(|s| !s.is_empty())
            .or(g.value)
            .unwrap_or_default();
        Self {
            name: clean(&s).unwrap_or(s),
        }
    }
}

impl<'de> Deserialize<'de> for Genre {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Named::deserialize(d)?.into())
    }
}

impl<'de> Deserialize<'de> for Playlist {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_map(Self::default())
    }
}

impl<'de> Visitor<'de> for Playlist {
    type Value = Self;
    fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
        f.write_str("playlist")
    }
    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Self, A::Error> {
        let [mut owner, mut changed] = [const { (None::<Cow<'de, str>>, None) }; 2];
        let cov = walk_map(&mut map, |key, map| {
            match key {
                "id" => put_pool(map, &mut self.id)?,
                "name" => put_str(map, &mut self.name)?,
                "comment" => put_str(map, &mut self.comment)?,
                "owner" => put_str(map, &mut owner.0)?,
                "ownerName" => put_str(map, &mut owner.1)?,
                "public" => read(map, &mut self.public)?,
                "songCount" => read(map, &mut self.song_count)?,
                "duration" => read(map, &mut self.duration)?,
                "changed" => put_str(map, &mut changed.0)?,
                "updatedAt" => put_str(map, &mut changed.1)?,
                "rules" => read(map, &mut self.rules)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        let pick = |(p, alt): (Option<Cow<'de, str>>, Option<Cow<'de, str>>)| {
            p.filter(|s| !s.is_empty())
                .or(alt)
                .map_or_else(String::new, Cow::into_owned)
        };
        [self.owner, self.changed] = [owner, changed].map(pick);
        self.cover = cov.intern(&self.id, "", false, false);
        Ok(self)
    }
}

pub(super) fn or_default<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(
    d: D,
) -> Result<T, D::Error> {
    Ok(Option::deserialize(d)?.unwrap_or_default())
}

pub(super) fn clean_str<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::<Text<'de>>::deserialize(d)?
        .map_or_else(String::new, |Text(s)| clean_cow(s).into_owned()))
}

#[derive(Deserialize)]
#[serde(untagged)]
enum LyricLine<'a> {
    Pair(Option<u64>, #[serde(borrow)] Text<'a>),
    Obj {
        start: Option<u64>,
        #[serde(borrow)]
        value: Option<Text<'a>>,
    },
}

pub(super) fn lyrics_lines<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Vec<(Option<u64>, String)>, D::Error> {
    let lines = Option::<Vec<LyricLine<'de>>>::deserialize(d)?.unwrap_or_default();
    Ok(lines
        .into_iter()
        .map(|l| match l {
            LyricLine::Pair(start, Text(s)) => (start, clean_cow(s).into_owned()),
            LyricLine::Obj { start, value } => (
                start,
                value.map_or_else(String::new, |Text(s)| clean_cow(s).into_owned()),
            ),
        })
        .collect())
}

#[derive(Default, Deserialize)]
struct AlbumTags {
    releasetype: Option<Vec<String>>,
    recordlabel: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ReleaseDate<'a> {
    #[serde(borrow)]
    Str(Text<'a>),
    Obj {
        year: Option<u64>,
        month: Option<u64>,
        day: Option<u64>,
    },
}

fn fix_artists(artists: &mut Vec<Artist>, artist: &str, artist_id: &str) -> Option<String> {
    match (artist.is_empty(), artists.len()) {
        (true, _) | (_, 1) => None,
        (_, 0) => {
            let cover = Cover::default().intern(artist_id, "", false, true);
            let (id, name) = (intern(artist_id), intern(artist));
            artists.push(Artist {
                id,
                name,
                cover,
                ..Default::default()
            });
            None
        }
        _ => join_artists(artist, artists.iter().map(|a| &*a.name)),
    }
}

impl<'de> Deserialize<'de> for Album {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_map(Self::default())
    }
}

impl<'de> Visitor<'de> for Album {
    type Value = Self;
    fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
        f.write_str("album")
    }
    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Self, A::Error> {
        let [mut artist, mut artist_id, mut created] = [const { (None::<Cow<'de, str>>, None) }; 3];
        let (mut year, mut comp, mut date) = ((None::<u32>, None), (None::<bool>, None), None);
        let (mut mbz, mut types, mut rec) = (None::<Cow<'de, str>>, None, None::<Vec<Named>>);
        let (mut tags, mut parts) = (AlbumTags::default(), Group::default());
        let (mut genres, mut artists, mut album_artists) = (Vec::<Named>::new(), Vec::new(), None);
        let cov = walk_map(&mut map, |key, map| {
            match key {
                "id" => put_pool(map, &mut self.id)?,
                "name" => put_pool(map, &mut self.name)?,
                "artist" => put_str(map, &mut artist.0)?,
                "albumArtist" => put_str(map, &mut artist.1)?,
                "artistId" => put_str(map, &mut artist_id.0)?,
                "albumArtistId" => put_str(map, &mut artist_id.1)?,
                "year" => read(map, &mut year.0)?,
                "maxYear" => read(map, &mut year.1)?,
                "songCount" => read(map, &mut self.song_count)?,
                "duration" => read(map, &mut self.duration)?,
                "playCount" => read(map, &mut self.play_count)?,
                "starred" => _ = read_star(map, &mut self.starred)?,
                "compilation" => read(map, &mut comp.0)?,
                "isCompilation" => read(map, &mut comp.1)?,
                "releaseTypes" => read(map, &mut types)?,
                "mbzAlbumType" => put_str(map, &mut mbz)?,
                "tags" => read(map, &mut tags)?,
                "labels" => read(map, &mut self.labels)?,
                "recordLabels" => read(map, &mut rec)?,
                "releaseDate" => read(map, &mut date)?,
                "created" => put_str(map, &mut created.0)?,
                "createdAt" => put_str(map, &mut created.1)?,
                "genre" => put_pool(map, &mut self.genre)?,
                "genres" => read(map, &mut genres)?,
                "artists" => read(map, &mut artists)?,
                "albumArtists" => read(map, &mut album_artists)?,
                "participants" => read(map, &mut parts)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        let mut artists = parts.artist.unwrap_or(artists);
        let (ar, aid) = (
            artist.0.as_deref().unwrap_or(""),
            artist_id.0.as_deref().unwrap_or(""),
        );
        artist.0 = fix_artists(&mut artists, ar, aid)
            .map(Cow::Owned)
            .or(artist.0);
        let pick = |(p, alt): (Option<Cow<'de, str>>, Option<Cow<'de, str>>)| {
            intern(p.filter(|s| !s.is_empty()).or(alt).as_deref().unwrap_or(""))
        };
        [self.artist, self.artist_id, self.created] = [artist, artist_id, created].map(pick);
        self.year = year.0.or(year.1).unwrap_or(0);
        self.compilation = comp.0.or(comp.1).unwrap_or(false);
        if let Some(d) = date {
            self.release_date = intern(&match d {
                ReleaseDate::Str(Text(s)) => clean_cow(s),
                ReleaseDate::Obj { year, month, day } => {
                    match [year, month, day].map(|n| n.filter(|&v| v > 0)) {
                        [Some(y), Some(m), Some(d)] => format!("{y:04}-{m:02}-{d:02}").into(),
                        [Some(y), Some(m), None] => format!("{y:04}-{m:02}").into(),
                        [Some(y), None, _] => format!("{y:04}").into(),
                        [None, ..] => "".into(),
                    }
                }
            });
        }
        let mbz = mbz.map(|s| s.split(['/', ';', ',']).map(|t| t.trim().into()).collect());
        self.release_types = types.or(tags.releasetype).or(mbz).unwrap_or_default();
        let rec = rec.map(|v| v.into_iter().filter_map(|l| l.name).collect());
        if let Some(l) = tags.recordlabel.or(rec) {
            self.labels = l;
        }
        self.genres = genres.into_iter().map(Genre::from).collect();
        let clean_in = |s: &mut String| clean(s).into_iter().for_each(|c| *s = c);
        self.release_types
            .iter_mut()
            .chain(&mut self.labels)
            .for_each(clean_in);
        self.artists = intern_list(artists);
        if let Some(SharedArtists(a)) = parts.albumartist.or(album_artists) {
            self.album_artists = a;
        }
        self.cover = cov.intern(&self.id, "", false, false);
        Ok(self)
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
    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Self, A::Error> {
        let (mut stream_url, mut radio_name, mut explicit_status) = (None, None, None);
        let (mut starred_at, mut star_str, mut rg_nested, mut rg_alt) =
            (None, None, None::<Rg>, Rg::default());
        let (mut artists, mut parts) = (Vec::<Artist>::new(), Group::default());
        let mut cov = walk_map(&mut map, |key, map| {
            match key {
                "id" => put_str(map, &mut self.id)?,
                "title" => put_str(map, &mut self.title)?,
                "name" => put_str(map, &mut radio_name)?,
                "track" | "trackNumber" => read(map, &mut self.track)?,
                "discNumber" => read(map, &mut self.disc)?,
                "duration" => read(map, &mut self.duration)?,
                "album" => put_pool(map, &mut self.album)?,
                "albumId" => put_pool(map, &mut self.album_id)?,
                "artist" => put_pool(map, &mut self.artist)?,
                "artistId" => put_pool(map, &mut self.artist_id)?,
                "genre" => put_pool(map, &mut self.genre)?,
                "year" => read(map, &mut self.year)?,
                "samplingRate" | "sampleRate" => read(map, &mut self.sampling_rate)?,
                "bitRate" => read(map, &mut self.bit_rate)?,
                "suffix" => put_pool(map, &mut self.suffix)?,
                "playCount" => read(map, &mut self.play_count)?,
                "userRating" | "rating" => read(map, &mut self.user_rating)?,
                "starred" => star_str = read_star(map, &mut self.starred)?.or(star_str.take()),
                "starredAt" => put_str(map, &mut starred_at)?,
                "created" | "createdAt" => put_pool(map, &mut self.created)?,
                "isDir" => read(map, &mut self.is_dir)?,
                "explicit" => read(map, &mut self.explicit)?,
                "explicitStatus" => put_str(map, &mut explicit_status)?,
                "artists" => read(map, &mut artists)?,
                "participants" => read(map, &mut parts)?,
                "streamUrl" => put_str(map, &mut stream_url)?,
                "url" => put_str(map, &mut self.url)?,
                "replayGain" => read(map, &mut rg_nested)?,
                "trackGain" => self.rg.set(0, map.next_value()?),
                "albumGain" => self.rg.set(1, map.next_value()?),
                "trackPeak" => self.rg.set(2, map.next_value()?),
                "albumPeak" => self.rg.set(3, map.next_value()?),
                "rgTrackGain" => rg_alt.set(0, map.next_value()?),
                "rgAlbumGain" => rg_alt.set(1, map.next_value()?),
                "rgTrackPeak" => rg_alt.set(2, map.next_value()?),
                "rgAlbumPeak" => rg_alt.set(3, map.next_value()?),
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        let mut artists = parts
            .artist
            .filter(|a| !self.is_dir && !a.is_empty())
            .unwrap_or(artists);
        if let Some(at) = starred_at.or(star_str.filter(|_| !self.is_dir)) {
            self.starred_at = if at.is_empty() {
                empty_str()
            } else {
                at.into()
            };
        }
        if let Some(u) = stream_url {
            self.url = u.into();
            if let Some(name) = radio_name.filter(|_| !self.is_dir) {
                (self.title, cov.0[0]) = (name.into(), Some("".into()));
            }
        }
        if !self.is_dir {
            if let Some(j) = fix_artists(&mut artists, &self.artist, &self.artist_id) {
                self.artist = intern(&j);
            }
            self.explicit = explicit_status.map_or(self.explicit, |e| e.starts_with('e'));
            self.rg = rg_nested.map_or(self.rg, |n| n.or(self.rg)).or(rg_alt);
        }
        self.artists = intern_list(artists);
        self.cover = cov.intern(&self.id, &self.album_id, self.is_dir, false);
        Ok(self)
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
        Loose::Str(s) => Ok(Some(clean_cow(s).into_owned())),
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
    Song, Artist, Album, Playlist, LyricsRow, Option<Group> => |s| s.next_element();
    Value => |s| {
        let Some(mut row) = s.next_element()? else { return Ok(None) };
        normalize(&mut row);
        Ok(Some(row))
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
    let id = TypeId::of::<T>();
    if id == TypeId::of::<Value>()
        || id == TypeId::of::<Vec<Value>>()
        || id == TypeId::of::<String>()
    {
        normalize(&mut value);
    }
    let value = serde_json::from_value::<Option<T>>(value).map_err(unexpected)?;
    Ok(value.unwrap_or_default())
}
