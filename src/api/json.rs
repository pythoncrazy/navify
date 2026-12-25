use std::borrow::Cow;
use std::fmt::Formatter;
use std::marker::PhantomData;
use std::mem::replace;

use anyhow::{Result, anyhow};
use serde::de::{DeserializeSeed, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};

use super::pool::{intern, intern_list, intern_round};
use super::{Artist, Data, Rg, Song};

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
                let names = || all.iter().filter_map(|a| a["name"].as_str());
                let same = |sep| {
                    names().enumerate().try_fold(artist, |r, (i, n)| match i {
                        0 => r.strip_prefix(n),
                        _ => r.strip_prefix(sep)?.strip_prefix(n),
                    }) == Some("")
                };
                if ["/", " / ", "; ", ";", " \u{2022} "].into_iter().any(same) {
                    let joined = names().collect::<Vec<_>>().join(", ");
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
    let album = text(map, "albumId").is_some_and(|s| !s.is_empty())
        && text(map, "coverArt").is_none_or(|c| c.starts_with("mf-"))
        && !is_dir;
    let own = map.get("hasCoverArt") != Some(&Value::Bool(false));
    let hash = map.remove("imageHash").filter(|_| !(album && own));
    let art = map.remove("coverArt").filter(|c| !album && c != "");
    let owner = if own && !album { "id" } else { "albumId" };
    let id = (!map.contains_key("cover")).then(|| text(map, owner));
    let id = id.flatten().map(Value::from);
    if let Some(cover) = art.or(id) {
        let new = match (cover.as_str(), hash.as_ref().and_then(Value::as_str)) {
            (Some(i), Some(h)) => Some(format!("{i}#{h}").into()),
            (Some(i), None) => match i.split_once('-') {
                Some(("dc", r)) => r.split(':').next().map(Value::from),
                Some(("al" | "ar" | "mf" | "pl", r)) => {
                    r.rsplit_once('_').map(|(i, h)| format!("{i}#{h}").into())
                }
                _ => None,
            },
            _ => None,
        };
        map.insert("cover".into(), new.unwrap_or(cover));
    }
    let children = map.iter_mut().filter(|(key, _)| *key != "rules");
    children.for_each(|(_, child)| normalize(child));
}

fn resolve_cover<'a>(
    cover: Option<Cow<'a, str>>,
    art: Option<Cow<'a, str>>,
    id: &'a str,
    album_id: &'a str,
    own: bool,
    hash: Option<&str>,
    is_dir: bool,
) -> Cow<'a, str> {
    let album =
        !album_id.is_empty() && art.as_deref().is_none_or(|c| c.starts_with("mf-")) && !is_dir;
    let hash = hash.filter(|_| !(album && own));
    let art = art.filter(|c| !album && !c.is_empty());
    let owner = if own && !album { id } else { album_id };
    let fallback = cover
        .is_none()
        .then_some(owner)
        .filter(|s| !s.is_empty())
        .map(Cow::Borrowed);
    let Some(base) = art.or(fallback) else {
        return cover.unwrap_or_default();
    };
    if let Some(h) = hash {
        return format!("{base}#{h}").into();
    }
    match base.split_once('-') {
        Some(("dc", r)) => match r.split(':').next() {
            Some(s) => s.to_owned().into(),
            None => base,
        },
        Some(("al" | "ar" | "mf" | "pl", r)) => match r.rsplit_once('_') {
            Some((i, h)) => format!("{i}#{h}").into(),
            None => base,
        },
        _ => base,
    }
}

fn next_str<'de, A: MapAccess<'de>>(map: &mut A) -> Result<Option<Cow<'de, str>>, A::Error> {
    #[derive(Deserialize)]
    struct Opt<'a>(#[serde(borrow)] Option<Cow<'a, str>>);
    Ok(map.next_value::<Opt<'de>>()?.0.map(clean))
}

fn next_or<'de, A: MapAccess<'de>, T: Deserialize<'de>>(map: &mut A, d: T) -> Result<T, A::Error> {
    Ok(map.next_value::<Option<T>>()?.unwrap_or(d))
}

macro_rules! seed {
    ($t:ty => $v:ty, $fn:ident) => {
        impl<'de> DeserializeSeed<'de> for $t {
            type Value = $v;
            fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<$v, D::Error> {
                d.$fn(self)
            }
        }
    };
}

struct Starred;
seed!(Starred => (bool, Option<Cow<'de, str>>), deserialize_any);
impl<'de> Visitor<'de> for Starred {
    type Value = (bool, Option<Cow<'de, str>>);
    fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
        f.write_str("bool, string, or null")
    }
    fn visit_bool<E: Error>(self, v: bool) -> Result<Self::Value, E> {
        Ok((v, None))
    }
    fn visit_borrowed_str<E: Error>(self, v: &'de str) -> Result<Self::Value, E> {
        let s = clean(Cow::Borrowed(v));
        Ok((!s.is_empty(), Some(s)))
    }
    fn visit_str<E: Error>(self, v: &str) -> Result<Self::Value, E> {
        let s = clean(Cow::Owned(v.to_owned()));
        Ok((!s.is_empty(), Some(s)))
    }
    fn visit_unit<E: Error>(self) -> Result<Self::Value, E> {
        Ok((false, None))
    }
    fn visit_none<E: Error>(self) -> Result<Self::Value, E> {
        Ok((false, None))
    }
}

#[derive(Clone, Copy)]
struct RawArtist;
seed!(RawArtist => Artist, deserialize_map);
impl<'de> Visitor<'de> for RawArtist {
    type Value = Artist;
    fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
        f.write_str("artist")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Artist, A::Error> {
        let (mut id, mut name, mut cover, mut art, mut hash) = (None, None, None, None, None);
        let (mut album_count, mut song_count, mut play_count) = (0, 0, 0);
        let (mut own, mut starred, mut mbid) = (true, false, String::new());
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            match &*key {
                "id" => id = next_str(&mut map)?,
                "name" => name = next_str(&mut map)?,
                "cover" => cover = next_str(&mut map)?,
                "coverArt" => art = next_str(&mut map)?,
                "imageHash" => hash = next_str(&mut map)?,
                "hasCoverArt" => own = next_or(&mut map, true)?,
                "albumCount" => album_count = next_or(&mut map, 0)?,
                "songCount" => song_count = next_or(&mut map, 0)?,
                "playCount" => play_count = next_or(&mut map, 0)?,
                "starred" => starred = map.next_value_seed(Starred)?.0,
                "musicBrainzId" | "mbzArtistId" => {
                    mbid = next_str(&mut map)?.map_or(mbid, Cow::into_owned)
                }
                _ => _ = map.next_value::<IgnoredAny>()?,
            }
        }
        let id_s = id.as_deref().unwrap_or_default();
        let cov = resolve_cover(cover, art, id_s, "", own, hash.as_deref(), false);
        Ok(Artist {
            id: intern(id_s),
            name: intern(name.as_deref().unwrap_or_default()),
            cover: intern_round(&cov),
            album_count,
            song_count,
            play_count,
            starred,
            music_brainz_id: mbid,
        })
    }
}

struct ArtistList<'a>(&'a mut Vec<Artist>);
seed!(ArtistList<'_> => (), deserialize_any);
impl<'de> Visitor<'de> for ArtistList<'_> {
    type Value = ();
    fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
        f.write_str("artist list")
    }
    fn visit_unit<E: Error>(self) -> Result<(), E> {
        Ok(())
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while let Some(a) = seq.next_element_seed(RawArtist)? {
            self.0.push(a);
        }
        Ok(())
    }
}

struct GroupField<'a>(&'a mut Vec<Artist>, &'static str, bool);
seed!(GroupField<'_> => (), deserialize_any);
impl<'de> Visitor<'de> for GroupField<'_> {
    type Value = ();
    fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
        f.write_str("object")
    }
    fn visit_unit<E: Error>(self) -> Result<(), E> {
        Ok(())
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(k) = map.next_key::<Cow<'de, str>>()? {
            if k == self.1 {
                if self.2 {
                    self.0.clear();
                }
                map.next_value_seed(ArtistList(self.0))?;
            } else {
                let _ = map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct RawSong;
seed!(RawSong => Song, deserialize_map);
impl<'de> Visitor<'de> for RawSong {
    type Value = Song;
    fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
        f.write_str("song")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Song, A::Error> {
        let mut s = Song::default();
        let (mut cover, mut art, mut hash) = (None, None, None);
        let (mut own, mut has_stream, mut radio_name) = (true, false, None);
        let (mut starred_at_set, mut star_str) = (false, None);
        let (mut artists, mut part_artists) = (Vec::new(), Vec::new());
        let (mut explicit_status, mut rg_nested) = (None, None);
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            match &*key {
                "id" => s.id = next_str(&mut map)?.map_or(s.id, Into::into),
                "title" => s.title = next_str(&mut map)?.map_or(s.title, Into::into),
                "name" => radio_name = next_str(&mut map)?,
                "track" | "trackNumber" => s.track = next_or(&mut map, 0)?,
                "discNumber" => s.disc = next_or(&mut map, 0)?,
                "duration" => s.duration = next_or(&mut map, 0.0)?,
                "album" => s.album = next_str(&mut map)?.map_or(s.album, |v| intern(&v)),
                "albumId" => s.album_id = next_str(&mut map)?.map_or(s.album_id, |v| intern(&v)),
                "artist" => s.artist = next_str(&mut map)?.map_or(s.artist, |v| intern(&v)),
                "artistId" => s.artist_id = next_str(&mut map)?.map_or(s.artist_id, |v| intern(&v)),
                "genre" => s.genre = next_str(&mut map)?.map_or(s.genre, |v| intern(&v)),
                "year" => s.year = next_or(&mut map, 0)?,
                "samplingRate" | "sampleRate" => s.sampling_rate = next_or(&mut map, 0)?,
                "bitRate" => s.bit_rate = next_or(&mut map, 0)?,
                "suffix" => s.suffix = next_str(&mut map)?.map_or(s.suffix, |v| intern(&v)),
                "playCount" => s.play_count = next_or(&mut map, 0)?,
                "userRating" | "rating" => s.user_rating = next_or(&mut map, 0)?,
                "starred" => (s.starred, star_str) = map.next_value_seed(Starred)?,
                "starredAt" => {
                    if let Some(v) = next_str(&mut map)? {
                        (s.starred_at, starred_at_set) = (v.into(), true);
                    }
                }
                "created" | "createdAt" => {
                    s.created = next_str(&mut map)?.map_or(s.created, Into::into)
                }
                "cover" => cover = next_str(&mut map)?,
                "coverArt" => art = next_str(&mut map)?,
                "imageHash" => hash = next_str(&mut map)?,
                "hasCoverArt" => own = next_or(&mut map, true)?,
                "isDir" => s.is_dir = next_or(&mut map, false)?,
                "explicit" => s.explicit = next_or(&mut map, false)?,
                "explicitStatus" => explicit_status = next_str(&mut map)?,
                "artists" => {
                    artists.clear();
                    map.next_value_seed(ArtistList(&mut artists))?;
                }
                "participants" => {
                    map.next_value_seed(GroupField(&mut part_artists, "artist", true))?
                }
                "streamUrl" => {
                    if let Some(v) = next_str(&mut map)? {
                        (s.url, has_stream) = (v.into(), true);
                    }
                }
                "url" => s.url = next_str(&mut map)?.map_or(s.url, Into::into),
                "replayGain" => rg_nested = map.next_value::<Option<Rg>>()?,
                "trackGain" | "rgTrackGain" => s.rg.track_gain = map.next_value()?,
                "albumGain" | "rgAlbumGain" => s.rg.album_gain = map.next_value()?,
                "trackPeak" | "rgTrackPeak" => s.rg.track_peak = map.next_value()?,
                "albumPeak" | "rgAlbumPeak" => s.rg.album_peak = map.next_value()?,
                _ => _ = map.next_value::<IgnoredAny>()?,
            }
        }
        if !s.is_dir {
            if !part_artists.is_empty() {
                artists = part_artists;
            }
            if artists.is_empty() && !s.artist.is_empty() {
                artists.push(Artist {
                    id: s.artist_id.clone(),
                    name: s.artist.clone(),
                    cover: intern_round(&s.artist_id),
                    ..Default::default()
                });
            } else if artists.len() > 1 && !s.artist.is_empty() {
                let names = || artists.iter().map(|a| &*a.name);
                let same = |sep| {
                    names()
                        .enumerate()
                        .try_fold(&*s.artist, |r, (i, n)| match i {
                            0 => r.strip_prefix(n),
                            _ => r.strip_prefix(sep)?.strip_prefix(n),
                        })
                        == Some("")
                };
                if ["/", " / ", "; ", ";", " \u{2022} "].into_iter().any(same) {
                    s.artist = intern(&names().collect::<Vec<_>>().join(", "));
                }
            }
            if let Some(status) = explicit_status {
                s.explicit = status.starts_with('e');
            }
            if let Some(rg) = rg_nested {
                s.rg.track_gain = rg.track_gain.or(s.rg.track_gain);
                s.rg.album_gain = rg.album_gain.or(s.rg.album_gain);
                s.rg.track_peak = rg.track_peak.or(s.rg.track_peak);
                s.rg.album_peak = rg.album_peak.or(s.rg.album_peak);
            }
            if !starred_at_set && let Some(at) = star_str {
                s.starred_at = at.into();
            }
            if has_stream && let Some(name) = radio_name {
                (s.title, cover) = (name.into(), Some(Cow::Borrowed("")));
            }
        }
        s.artists = intern_list(artists);
        let cov = resolve_cover(
            cover,
            art,
            &s.id,
            &s.album_id,
            own,
            hash.as_deref(),
            s.is_dir,
        );
        s.cover = intern(&cov);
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

trait SeqSink<T>: Copy {
    fn read_seq<'de, A: SeqAccess<'de>>(self, seq: A, out: &mut Vec<T>) -> Result<(), A::Error>;
}

struct Normalized<T>(PhantomData<fn() -> T>);
impl<T> Clone for Normalized<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for Normalized<T> {}

impl<T: Data> SeqSink<T> for Normalized<T> {
    fn read_seq<'de, A: SeqAccess<'de>>(
        self,
        mut seq: A,
        out: &mut Vec<T>,
    ) -> Result<(), A::Error> {
        while let Some(mut row) = seq.next_element()? {
            normalize(&mut row);
            let row = serde_json::from_value(row);
            out.push(row.map_err(A::Error::custom)?);
        }
        Ok(())
    }
}

impl SeqSink<Song> for RawSong {
    fn read_seq<'de, A: SeqAccess<'de>>(
        self,
        mut seq: A,
        out: &mut Vec<Song>,
    ) -> Result<(), A::Error> {
        while let Some(song) = seq.next_element_seed(RawSong)? {
            out.push(song);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct GroupedArtists;

impl SeqSink<Artist> for GroupedArtists {
    fn read_seq<'de, A: SeqAccess<'de>>(
        self,
        mut seq: A,
        out: &mut Vec<Artist>,
    ) -> Result<(), A::Error> {
        while seq
            .next_element_seed(GroupField(out, "artist", false))?
            .is_some()
        {}
        Ok(())
    }
}

struct Rows<'a, T, S>(&'a [&'a str], &'a mut (Value, Vec<T>), &'a mut Value, S);

impl<'de, T, S: SeqSink<T>> DeserializeSeed<'de> for Rows<'_, T, S> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de, T, S: SeqSink<T>> Visitor<'de> for Rows<'_, T, S> {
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
                (true, _) => map.next_value_seed(Rows(rest, &mut *self.1, &mut *self.2, self.3))?,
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

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<(), A::Error> {
        if !self.0.is_empty() {
            return Err(A::Error::custom("Expected an object."));
        }
        self.3.read_seq(seq, &mut self.1.1)
    }
}

fn unexpected(e: serde_json::Error) -> anyhow::Error {
    anyhow!("The server returned an unexpected response: {e}")
}

fn rows_with<T, S: SeqSink<T>>(body: &[u8], path: &[&str], sink: S) -> Result<(Value, Vec<T>)> {
    let mut de = serde_json::Deserializer::from_slice(body);
    let (mut found, mut status) = ((Value::Null, Vec::new()), Value::Null);
    let read = Rows(path, &mut found, &mut status, sink).deserialize(&mut de);
    check_status(&status)?;
    read.and_then(|()| de.end()).map_err(unexpected)?;
    found.1.shrink_to_fit();
    Ok(found)
}

pub(super) fn rows<T: Data>(body: &[u8], path: &[&str]) -> Result<(Value, Vec<T>)> {
    rows_with(body, path, Normalized::<T>(PhantomData))
}

pub(super) fn song_rows(body: &[u8], path: &[&str]) -> Result<(Value, Vec<Song>)> {
    rows_with(body, path, RawSong)
}

pub(super) fn grouped_artist_rows(body: &[u8], root: &str) -> Result<Vec<Artist>> {
    Ok(rows_with(body, &["subsonic-response", root, "index"], GroupedArtists)?.1)
}

pub fn parse<T: Data>(mut value: Value) -> Result<T> {
    normalize(&mut value);
    let value = serde_json::from_value::<Option<T>>(value).map_err(unexpected)?;
    Ok(value.unwrap_or_default())
}

pub(super) fn take(value: &mut Value, key: &str) -> Value {
    value.get_mut(key).map(Value::take).unwrap_or_default()
}
