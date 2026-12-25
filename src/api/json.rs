use std::borrow::Cow;
use std::fmt::Formatter;
use std::mem::replace;

use anyhow::{Result, anyhow};
use serde::de::{DeserializeSeed, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};

use super::pool::{intern, intern_list, intern_round};
use super::{Album, Artist, Data, Playlist, Rg, Song};

pub const PARAGRAPHS: fn(char) -> bool =
    |c| matches!(c, '\u{1c}'..='\u{1e}' | '\u{85}' | '\u{2029}');

fn has_paragraphs(s: &str) -> bool {
    !s.bytes().all(|b| (0x20..0x7f).contains(&b)) && s.contains(PARAGRAPHS)
}

fn clean(s: Cow<'_, str>) -> Cow<'_, str> {
    match has_paragraphs(&s) {
        true => s.replace(PARAGRAPHS, " ").into(),
        false => s,
    }
}

fn join_artists<'a>(artist: &str, names: impl Iterator<Item = &'a str> + Clone) -> Option<String> {
    let same = |sep| {
        names
            .clone()
            .enumerate()
            .try_fold(artist, |r, (i, n)| match i {
                0 => r.strip_prefix(n),
                _ => r.strip_prefix(sep)?.strip_prefix(n),
            })
            == Some("")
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
        Value::String(s) if has_paragraphs(s) => return *s = s.replace(PARAGRAPHS, " "),
        _ => return,
    };
    fn text<'a>(m: &'a Map<String, Value>, k: &str) -> Option<&'a str> {
        m.get(k).and_then(Value::as_str)
    }
    map.retain(|_, v| !v.is_null());
    let is_dir = map.get("isDir") == Some(&Value::Bool(true));
    if !is_dir {
        if let Some(Value::Object(mut roles)) = map.remove("participants") {
            for (role, key) in [("artist", "artists"), ("albumartist", "albumArtists")] {
                map.extend(roles.remove(role).map(|list| (key.to_string(), list)));
            }
        }
        let artists = map
            .get("artists")
            .filter(|v| !matches!(v, Value::Array(a) if a.is_empty()));
        match (artists, text(map, "artist")) {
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
        if let Some(Value::String(status)) = map.remove("explicitStatus") {
            map.insert("explicit".into(), status.starts_with('e').into());
        }
        if let Some(Value::Object(gain)) = map.remove("replayGain") {
            map.extend(gain);
        }
        let mut tags = map.remove("tags").unwrap_or_default();
        let types = tags.get_mut("releasetype").map(Value::take).or_else(|| {
            let types = text(map, "mbzAlbumType")?.split(['/', ';', ',']);
            Some(types.map(|t| Value::from(t.trim())).collect())
        });
        if let Some(types) = types {
            map.entry("releaseTypes").or_insert(types);
        }
        let labels = tags.get_mut("recordlabel").map(Value::take).or_else(|| {
            let list = map.remove("recordLabels")?;
            let list = list.as_array()?.iter();
            Some(list.filter_map(|l| l.get("name").cloned()).collect())
        });
        map.extend(labels.map(|l| ("labels".to_string(), l)));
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
            for line in lines.iter_mut().filter(|l| l.is_object()) {
                *line = json!([line["start"], line["value"].as_str().unwrap_or_default()]);
            }
        }
        if map.contains_key("streamUrl")
            && let Some(name) = map.remove("name")
        {
            map.extend([("title".into(), name), ("cover".into(), "".into())]);
        }
    }
    let own = map.get("hasCoverArt") != Some(&Value::Bool(false));
    let (hash, art) = (map.remove("imageHash"), map.remove("coverArt"));
    let (a, h) = (
        art.as_ref().and_then(Value::as_str),
        hash.as_ref().and_then(Value::as_str),
    );
    let has = map.contains_key("cover").then_some(Cow::Borrowed(""));
    let mut cov = Cover(has, a.map(Cow::Borrowed), h.map(Cow::Borrowed), !own);
    let (id, al) = (
        text(map, "id").unwrap_or(""),
        text(map, "albumId").unwrap_or(""),
    );
    if let Some(c) = cov.resolve_in(id, al, is_dir) {
        map.insert("cover".into(), c.into_owned().into());
    }
    let children = map.iter_mut().filter(|(k, _)| *k != "rules");
    children.for_each(|(_, v)| normalize(v));
}

fn next_str<'de, A: MapAccess<'de>>(map: &mut A) -> Result<Option<Cow<'de, str>>, A::Error> {
    #[derive(Deserialize)]
    struct Opt<'a>(#[serde(borrow)] Option<Cow<'a, str>>);
    Ok(map.next_value::<Opt<'de>>()?.0.map(clean))
}

fn read<'de, A: MapAccess<'de>, T: Deserialize<'de> + Default>(map: &mut A) -> Result<T, A::Error> {
    Ok(map.next_value::<Option<T>>()?.unwrap_or_default())
}

fn next_star<'de, A: MapAccess<'de>>(
    map: &mut A,
) -> Result<(bool, Option<Cow<'de, str>>), A::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Star<'a> {
        Bool(bool),
        #[serde(borrow)]
        Str(Cow<'a, str>),
    }
    Ok(match map.next_value::<Option<Star<'de>>>()? {
        Some(Star::Bool(v)) => (v, None),
        Some(Star::Str(s)) => {
            let s = clean(s);
            (!s.is_empty(), Some(s))
        }
        None => (false, None),
    })
}

#[derive(Default)]
struct Cover<'a>(
    Option<Cow<'a, str>>,
    Option<Cow<'a, str>>,
    Option<Cow<'a, str>>,
    bool,
);

impl<'de> Cover<'de> {
    fn take<A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<bool, A::Error> {
        match key {
            "cover" => self.0 = next_str(map)?,
            "coverArt" => self.1 = next_str(map)?,
            "imageHash" => self.2 = next_str(map)?,
            "hasCoverArt" => self.3 = map.next_value::<Option<bool>>()? == Some(false),
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn resolve_in<'a>(&mut self, id: &'a str, al: &'a str, is_dir: bool) -> Option<Cow<'a, str>>
    where
        'de: 'a,
    {
        let (art, hash, own) = (self.1.take(), self.2.take(), !self.3);
        let album =
            !al.is_empty() && art.as_deref().is_none_or(|c| c.starts_with("mf-")) && !is_dir;
        let (hash, art) = (
            hash.filter(|_| !(album && own)),
            art.filter(|c| !album && !c.is_empty()),
        );
        let owner = crate::theme::either(own && !album, id, al);
        let fallback = self.0.is_none().then_some(owner).filter(|s| !s.is_empty());
        let base = art.or_else(|| fallback.map(Cow::Borrowed))?;
        if let Some(h) = hash {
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

struct StreamArtist(Artist);

impl<'de> Deserialize<'de> for StreamArtist {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = StreamArtist;
            fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
                f.write_str("artist")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let (mut a, mut cov) = (Artist::default(), Cover::default());
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    if cov.take(&key, &mut map)? {
                        continue;
                    }
                    match &*key {
                        "id" => a.id = next_str(&mut map)?.map_or(a.id, |v| intern(&v)),
                        "name" => a.name = next_str(&mut map)?.map_or(a.name, |v| intern(&v)),
                        "albumCount" => a.album_count = read(&mut map)?,
                        "songCount" => a.song_count = read(&mut map)?,
                        "playCount" => a.play_count = read(&mut map)?,
                        "starred" => a.starred = next_star(&mut map)?.0,
                        "musicBrainzId" | "mbzArtistId" => {
                            a.music_brainz_id =
                                next_str(&mut map)?.map_or(a.music_brainz_id, Cow::into_owned);
                        }
                        _ => _ = map.next_value::<IgnoredAny>()?,
                    }
                }
                let c = cov.resolve_in(&a.id, "", false).or(cov.0);
                a.cover = intern_round(c.as_deref().unwrap_or(""));
                Ok(StreamArtist(a))
            }
        }
        d.deserialize_map(V)
    }
}

#[derive(Deserialize)]
struct Group {
    #[serde(default)]
    artist: Option<Vec<StreamArtist>>,
}

struct RawSong;

impl<'de> DeserializeSeed<'de> for RawSong {
    type Value = Song;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Song, D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for RawSong {
    type Value = Song;
    fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
        f.write_str("song")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Song, A::Error> {
        let (mut s, mut cov) = (Song::default(), Cover::default());
        let (mut stream_url, mut radio_name, mut explicit_status) = (None, None, None);
        let (mut starred_at, mut star_str, mut rg_nested) = (None, None, None);
        let (mut artists, mut parts) = (Vec::<StreamArtist>::new(), Vec::new());
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            if cov.take(&key, &mut map)? {
                continue;
            }
            match &*key {
                "id" => s.id = next_str(&mut map)?.map_or(s.id, Into::into),
                "title" => s.title = next_str(&mut map)?.map_or(s.title, Into::into),
                "name" => radio_name = next_str(&mut map)?,
                "track" | "trackNumber" => s.track = read(&mut map)?,
                "discNumber" => s.disc = read(&mut map)?,
                "duration" => s.duration = read(&mut map)?,
                "album" => s.album = next_str(&mut map)?.map_or(s.album, |v| intern(&v)),
                "albumId" => s.album_id = next_str(&mut map)?.map_or(s.album_id, |v| intern(&v)),
                "artist" => s.artist = next_str(&mut map)?.map_or(s.artist, |v| intern(&v)),
                "artistId" => s.artist_id = next_str(&mut map)?.map_or(s.artist_id, |v| intern(&v)),
                "genre" => s.genre = next_str(&mut map)?.map_or(s.genre, |v| intern(&v)),
                "year" => s.year = read(&mut map)?,
                "samplingRate" | "sampleRate" => s.sampling_rate = read(&mut map)?,
                "bitRate" => s.bit_rate = read(&mut map)?,
                "suffix" => s.suffix = next_str(&mut map)?.map_or(s.suffix, |v| intern(&v)),
                "playCount" => s.play_count = read(&mut map)?,
                "userRating" | "rating" => s.user_rating = read(&mut map)?,
                "starred" => (s.starred, star_str) = next_star(&mut map)?,
                "starredAt" => starred_at = next_str(&mut map)?,
                "created" | "createdAt" => {
                    s.created = next_str(&mut map)?.map_or(s.created, Into::into);
                }
                "isDir" => s.is_dir = read(&mut map)?,
                "explicit" => s.explicit = read(&mut map)?,
                "explicitStatus" => explicit_status = next_str(&mut map)?,
                "artists" => artists = read(&mut map)?,
                "participants" => {
                    parts = read::<_, Option<Group>>(&mut map)?
                        .and_then(|g| g.artist)
                        .unwrap_or_default();
                }
                "streamUrl" => stream_url = next_str(&mut map)?,
                "url" => s.url = next_str(&mut map)?.map_or(s.url, Into::into),
                "replayGain" => rg_nested = map.next_value::<Option<Rg>>()?,
                "trackGain" | "rgTrackGain" => s.rg.track_gain = map.next_value()?,
                "albumGain" | "rgAlbumGain" => s.rg.album_gain = map.next_value()?,
                "trackPeak" | "rgTrackPeak" => s.rg.track_peak = map.next_value()?,
                "albumPeak" | "rgAlbumPeak" => s.rg.album_peak = map.next_value()?,
                _ => _ = map.next_value::<IgnoredAny>()?,
            }
        }
        let raw = crate::theme::either(!s.is_dir && !parts.is_empty(), parts, artists);
        let mut artists: Vec<Artist> = raw.into_iter().map(|a| a.0).collect();
        if let Some(at) = starred_at.or_else(|| (!s.is_dir).then_some(star_str).flatten()) {
            s.starred_at = at.into();
        }
        if let Some(u) = stream_url {
            s.url = u.into();
            if !s.is_dir
                && let Some(name) = radio_name
            {
                (s.title, cov.0) = (name.into(), Some(Cow::Borrowed("")));
            }
        }
        if !s.is_dir {
            if artists.is_empty() && !s.artist.is_empty() {
                artists.push(Artist {
                    id: s.artist_id.clone(),
                    name: s.artist.clone(),
                    cover: intern_round(&s.artist_id),
                    ..Default::default()
                });
            } else if artists.len() > 1
                && !s.artist.is_empty()
                && let Some(j) = join_artists(&s.artist, artists.iter().map(|a| &*a.name))
            {
                s.artist = intern(&j);
            }
            if let Some(status) = explicit_status {
                s.explicit = status.starts_with('e');
            }
            if let Some(n) = rg_nested {
                s.rg.track_gain = n.track_gain.or(s.rg.track_gain);
                s.rg.album_gain = n.album_gain.or(s.rg.album_gain);
                s.rg.track_peak = n.track_peak.or(s.rg.track_peak);
                s.rg.album_peak = n.album_peak.or(s.rg.album_peak);
            }
        }
        s.artists = intern_list(artists);
        let c = cov.resolve_in(&s.id, &s.album_id, s.is_dir).or(cov.0);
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
    let status = check_status(&body["subsonic-response"]);
    status.err().map_or(text, |e| e.to_string())
}

pub(super) trait StreamRow: Sized {
    fn next_row<'de, A: SeqAccess<'de>>(seq: &mut A) -> Result<Option<Self>, A::Error>;
}

fn norm_row<'de, T: Data, A: SeqAccess<'de>>(seq: &mut A) -> Result<Option<T>, A::Error> {
    let Some(mut row) = seq.next_element()? else {
        return Ok(None);
    };
    normalize(&mut row);
    serde_json::from_value(row)
        .map(Some)
        .map_err(A::Error::custom)
}

macro_rules! stream_rows {
    ($($t:ty => |$s:ident| $e:expr;)+) => {
        $(impl StreamRow for $t {
            fn next_row<'de, A: SeqAccess<'de>>($s: &mut A) -> Result<Option<Self>, A::Error> { $e }
        })+
    };
}
stream_rows! {
    Song => |s| s.next_element_seed(RawSong);
    Artist => |s| Ok(s.next_element::<StreamArtist>()?.map(|a| a.0));
    Option<Group> => |s| s.next_element();
    Album => |s| norm_row(s);
    Playlist => |s| norm_row(s);
    Value => |s| norm_row(s);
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
        let mut found = false;
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            match (&*key == *field, rest.len()) {
                (true, _) if replace(&mut found, true) => {
                    return Err(A::Error::custom("The server repeated a field."));
                }
                (true, _) => map.next_value_seed(Rows(rest, &mut *self.1, &mut *self.2))?,
                (_, 0) => self.1.0[key.into_owned()] = map.next_value()?,
                (_, 1) if matches!(&*key, "status" | "error") => {
                    self.2[key.into_owned()] = map.next_value()?;
                }
                _ => _ = map.next_value::<IgnoredAny>()?,
            }
        }
        if rest.len() == 2 && !found {
            return Err(A::Error::custom("The server response is missing."));
        }
        Ok(())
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

pub(super) fn rows<T: StreamRow>(body: &[u8], path: &[&str]) -> Result<(Value, Vec<T>)> {
    let mut de = serde_json::Deserializer::from_slice(body);
    let (mut found, mut status) = ((Value::Null, Vec::new()), Value::Null);
    let read = Rows(path, &mut found, &mut status).deserialize(&mut de);
    check_status(&status)?;
    read.and_then(|()| de.end()).map_err(unexpected)?;
    found.1.shrink_to_fit();
    Ok(found)
}

pub(super) fn grouped_artist_rows(body: &[u8], root: &str) -> Result<Vec<Artist>> {
    let (_, groups) = rows::<Option<Group>>(body, &["subsonic-response", root, "index"])?;
    let artists = groups
        .into_iter()
        .flatten()
        .flat_map(|g| g.artist.into_iter().flatten());
    Ok(artists.map(|a| a.0).collect())
}

pub fn parse<T: Data>(mut value: Value) -> Result<T> {
    normalize(&mut value);
    let value = serde_json::from_value::<Option<T>>(value).map_err(unexpected)?;
    Ok(value.unwrap_or_default())
}

pub(super) fn take(value: &mut Value, key: &str) -> Value {
    value.get_mut(key).map(Value::take).unwrap_or_default()
}
