use std::{borrow::Cow, fmt::Formatter, mem::replace};

use anyhow::{Result, anyhow};
use serde::de::{DeserializeSeed, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};

use super::pool::{intern, intern_list, intern_round};
use super::{Album, Artist, Data, Playlist, Rg, Song};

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
            lines
                .iter_mut()
                .filter(|l| l.is_object())
                .for_each(|l| *l = json!([l["start"], l["value"].as_str().unwrap_or("")]));
        }
        if map.contains_key("streamUrl")
            && let Some(name) = map.remove("name")
        {
            map.extend([("title".into(), name), ("cover".into(), "".into())]);
        }
    }
    let (art, hash) = (map.remove("coverArt"), map.remove("imageHash"));
    let [a, h] = [&art, &hash].map(|v| v.as_ref().and_then(Value::as_str).map(Cow::Borrowed));
    let no = map.get("hasCoverArt") == Some(&Value::Bool(false));
    let mut cov = Cover([map.contains_key("cover").then_some("".into()), a, h], no);
    let (id, al) = (
        text(map, "id").unwrap_or(""),
        text(map, "albumId").unwrap_or(""),
    );
    if let Some(c) = cov.resolve(id, al, is_dir) {
        map.insert("cover".into(), c.into_owned().into());
    }
    let children = map.iter_mut().filter(|(k, _)| *k != "rules");
    children.for_each(|(_, v)| normalize(v));
}

fn put_str<'de, A: MapAccess<'de>, T: From<Cow<'de, str>>>(
    map: &mut A,
    dst: &mut T,
) -> Result<(), A::Error> {
    #[derive(Deserialize)]
    struct Opt<'a>(#[serde(borrow)] Option<Cow<'a, str>>);
    if let Some(s) = map.next_value::<Opt<'de>>()?.0 {
        *dst = clean(&s).map_or(s, Cow::Owned).into();
    }
    Ok(())
}

fn put_pool<'de, A: MapAccess<'de>>(map: &mut A, dst: &mut super::Id) -> Result<(), A::Error> {
    let mut s = None::<Cow<'de, str>>;
    put_str(map, &mut s)?;
    s.into_iter().for_each(|v| *dst = intern(&v));
    Ok(())
}

fn read<'de, A: MapAccess<'de>, T: Deserialize<'de>>(
    map: &mut A,
    dst: &mut T,
) -> Result<(), A::Error> {
    if let Some(v) = map.next_value::<Option<T>>()? {
        *dst = v;
    }
    Ok(())
}

fn read_star<'de, A: MapAccess<'de>>(
    map: &mut A,
    on: &mut bool,
    at: Option<&mut Option<Cow<'de, str>>>,
) -> Result<(), A::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Star<'a> {
        Bool(bool),
        #[serde(borrow)]
        Str(Cow<'a, str>),
    }
    match map.next_value::<Option<Star<'de>>>()? {
        Some(Star::Bool(v)) => *on = v,
        Some(Star::Str(s)) => {
            *on = !s.is_empty();
            if let Some(at) = at {
                *at = Some(clean(&s).map_or(s, Cow::Owned));
            }
        }
        None => {}
    }
    Ok(())
}

#[derive(Default)]
struct Cover<'a>([Option<Cow<'a, str>>; 3], bool);

impl<'de> Cover<'de> {
    fn take<A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<bool, A::Error> {
        match key {
            "cover" => put_str(map, &mut self.0[0])?,
            "coverArt" => put_str(map, &mut self.0[1])?,
            "imageHash" => put_str(map, &mut self.0[2])?,
            "hasCoverArt" => self.1 = map.next_value::<Option<bool>>()?.map_or(self.1, |v| !v),
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn resolve<'a>(&mut self, id: &'a str, al: &'a str, dir: bool) -> Option<Cow<'a, str>>
    where
        'de: 'a,
    {
        let (a, hash, own) = (self.0[1].take(), self.0[2].take(), !self.1);
        let album = !al.is_empty() && !dir && a.as_deref().is_none_or(|c| c.starts_with("mf-"));
        let owner = crate::theme::either(own && !album, id, al);
        let fb = (self.0[0].is_none() && !owner.is_empty()).then_some(Cow::Borrowed(owner));
        let base = a.filter(|c| !album && !c.is_empty()).or(fb)?;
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

pub(super) struct StreamArtist(pub(super) Artist);

impl<'de> Deserialize<'de> for StreamArtist {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_map(Self(Artist::default()))
    }
}

impl<'de> Visitor<'de> for StreamArtist {
    type Value = Self;
    fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
        f.write_str("artist")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self, A::Error> {
        let (mut a, mut cov) = (self.0, Cover::default());
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            if cov.take(&key, &mut map)? {
                continue;
            }
            match &*key {
                "id" => put_pool(&mut map, &mut a.id)?,
                "name" => put_pool(&mut map, &mut a.name)?,
                "albumCount" => read(&mut map, &mut a.album_count)?,
                "songCount" => read(&mut map, &mut a.song_count)?,
                "playCount" => read(&mut map, &mut a.play_count)?,
                "starred" => read_star(&mut map, &mut a.starred, None)?,
                "musicBrainzId" | "mbzArtistId" => put_str(&mut map, &mut a.music_brainz_id)?,
                _ => _ = map.next_value::<IgnoredAny>()?,
            }
        }
        let c = cov.resolve(&a.id, "", false).or(cov.0[0].take());
        a.cover = intern_round(c.as_deref().unwrap_or(""));
        Ok(Self(a))
    }
}

#[derive(Default, Deserialize)]
pub(super) struct Group {
    #[serde(default)]
    pub(super) artist: Option<Vec<StreamArtist>>,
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
        let (mut starred_at, mut star_str, mut rg_nested) = (None, None, None::<Rg>);
        let (mut artists, mut parts) = (Vec::<StreamArtist>::new(), Vec::new());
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
                "starred" => read_star(&mut map, &mut s.starred, Some(&mut star_str))?,
                "starredAt" => put_str(&mut map, &mut starred_at)?,
                "created" | "createdAt" => put_str(&mut map, &mut s.created)?,
                "isDir" => read(&mut map, &mut s.is_dir)?,
                "explicit" => read(&mut map, &mut s.explicit)?,
                "explicitStatus" => put_str(&mut map, &mut explicit_status)?,
                "artists" => read(&mut map, &mut artists)?,
                "participants" => {
                    if let Some(Group { artist: Some(a) }) = map.next_value()? {
                        parts = a;
                    }
                }
                "streamUrl" => put_str(&mut map, &mut stream_url)?,
                "url" => put_str(&mut map, &mut s.url)?,
                "replayGain" => read(&mut map, &mut rg_nested)?,
                "trackGain" | "rgTrackGain" => read(&mut map, &mut s.rg.track_gain)?,
                "albumGain" | "rgAlbumGain" => read(&mut map, &mut s.rg.album_gain)?,
                "trackPeak" | "rgTrackPeak" => read(&mut map, &mut s.rg.track_peak)?,
                "albumPeak" | "rgAlbumPeak" => read(&mut map, &mut s.rg.album_peak)?,
                _ => _ = map.next_value::<IgnoredAny>()?,
            }
        }
        let raw = crate::theme::either(!s.is_dir && !parts.is_empty(), parts, artists);
        let mut artists: Vec<Artist> = raw.into_iter().map(|a| a.0).collect();
        let at = starred_at.or(star_str.filter(|_| !s.is_dir));
        s.starred_at = at.map_or(s.starred_at, Into::into);
        if let Some(u) = stream_url {
            s.url = u.into();
            if let Some(name) = radio_name.filter(|_| !s.is_dir) {
                (s.title, cov.0[0]) = (name.into(), Some("".into()));
            }
        }
        if !s.is_dir {
            if artists.is_empty() && !s.artist.is_empty() {
                let cover = Cover::default().resolve(&s.artist_id, "", false);
                artists.push(Artist {
                    id: s.artist_id.clone(),
                    name: s.artist.clone(),
                    cover: intern_round(cover.as_deref().unwrap_or("")),
                    ..Default::default()
                });
            } else if artists.len() > 1
                && !s.artist.is_empty()
                && let Some(j) = join_artists(&s.artist, artists.iter().map(|a| &*a.name))
            {
                s.artist = intern(&j);
            }
            s.explicit = explicit_status.map_or(s.explicit, |e| e.starts_with('e'));
            if let Some(n) = rg_nested {
                s.rg.track_gain = n.track_gain.or(s.rg.track_gain);
                s.rg.album_gain = n.album_gain.or(s.rg.album_gain);
                s.rg.track_peak = n.track_peak.or(s.rg.track_peak);
                s.rg.album_peak = n.album_peak.or(s.rg.album_peak);
            }
        }
        s.artists = intern_list(artists);
        let c = cov
            .resolve(&s.id, &s.album_id, s.is_dir)
            .or(cov.0[0].take());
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
    check_status(&body["subsonic-response"])
        .err()
        .map_or(text, |e| e.to_string())
}

pub(super) trait StreamRow: Sized {
    fn next_row<'de, A: SeqAccess<'de>>(seq: &mut A) -> Result<Option<Self>, A::Error>;
}

macro_rules! stream_rows {
    ($($($t:ty),+ => |$s:ident| $e:expr;)+) => {
        $($(impl StreamRow for $t {
            fn next_row<'de, A: SeqAccess<'de>>($s: &mut A) -> Result<Option<Self>, A::Error> { $e }
        })+)+
    };
}
#[derive(Default)]
pub(super) struct LyricsRow {
    pub(super) id: Option<String>,
    pub(super) lyrics: Option<String>,
}

struct OptStr(Option<String>);

impl<'de> Deserialize<'de> for OptStr {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = OptStr;
            fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
                f.write_str("any value")
            }
            fn visit_str<E: Error>(self, v: &str) -> Result<OptStr, E> {
                Ok(OptStr(Some(clean(v).unwrap_or_else(|| v.to_owned()))))
            }
            fn visit_string<E: Error>(self, v: String) -> Result<OptStr, E> {
                Ok(OptStr(Some(clean(&v).unwrap_or(v))))
            }
            fn visit_unit<E: Error>(self) -> Result<OptStr, E> {
                Ok(OptStr(None))
            }
            fn visit_bool<E: Error>(self, _: bool) -> Result<OptStr, E> {
                Ok(OptStr(None))
            }
            fn visit_i64<E: Error>(self, _: i64) -> Result<OptStr, E> {
                Ok(OptStr(None))
            }
            fn visit_u64<E: Error>(self, _: u64) -> Result<OptStr, E> {
                Ok(OptStr(None))
            }
            fn visit_f64<E: Error>(self, _: f64) -> Result<OptStr, E> {
                Ok(OptStr(None))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut s: A) -> Result<OptStr, A::Error> {
                while s.next_element::<IgnoredAny>()?.is_some() {}
                Ok(OptStr(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<OptStr, A::Error> {
                while m.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(OptStr(None))
            }
        }
        d.deserialize_any(V)
    }
}

impl<'de> Deserialize<'de> for LyricsRow {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_map(Self::default())
    }
}

impl<'de> Visitor<'de> for LyricsRow {
    type Value = Self;
    fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
        f.write_str("lyrics row")
    }
    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Self, A::Error> {
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            match &*key {
                "id" => self.id = map.next_value::<OptStr>()?.0,
                "lyrics" => self.lyrics = map.next_value::<OptStr>()?.0,
                _ => _ = map.next_value::<IgnoredAny>()?,
            }
        }
        Ok(self)
    }
}

stream_rows! {
    Song => |s| s.next_element_seed(RawSong);
    Artist => |s| Ok(s.next_element::<StreamArtist>()?.map(|a| a.0));
    LyricsRow => |s| s.next_element();
    Option<Group> => |s| s.next_element();
    Album, Playlist, Value => |s| {
        let Some(mut row) = s.next_element()? else { return Ok(None) };
        normalize(&mut row);
        Ok(Some(serde_json::from_value(row).map_err(A::Error::custom)?))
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

pub(super) fn rows<T: StreamRow>(body: &[u8], path: &[&str]) -> Result<(Value, Vec<T>)> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_rows_keep_earlier_values_when_alias_fields_are_null() {
        let raw = r#"[{
            "id": "s1", "title": "Caf\u00e9 \"Live\"\u2029One",
            "trackNumber": 7, "track": null, "discNumber": 2, "duration": 210.5,
            "sampleRate": 48000, "samplingRate": null, "bitRate": 320, "playCount": 9,
            "rating": 5, "userRating": null,
            "rgTrackGain": -6.5, "trackGain": null, "rgAlbumGain": -4.0, "albumGain": null,
            "rgTrackPeak": 0.95, "trackPeak": null, "rgAlbumPeak": 0.98, "albumPeak": null,
            "artist": "The Band", "artistId": "ar-42_h1",
            "createdAt": "2026-01-01", "created": null,
            "starred": "2026-02-02", "starredAt": null,
            "unknown": {"nested": [1, null, {"ok": true}]}
        }]"#;
        let (_, streamed) = rows::<Song>(raw.as_bytes(), &[]).expect("stream songs");
        let parsed: Vec<Song> = parse(serde_json::from_str(raw).expect("value")).expect("parse");
        assert_eq!(
            serde_json::to_value(&streamed).expect("json"),
            serde_json::to_value(&parsed).expect("json")
        );

        let artist_raw = r#"[{
            "id": "ar-1_h2", "name": "Caf\u00e9\u0085Band",
            "albumCount": 3, "songCount": 12, "playCount": 4,
            "mbzArtistId": "mb-1", "musicBrainzId": null,
            "coverArt": "ar-1_h2", "cover": null, "starred": "2026-01-01",
            "extra": {"a": [1, 2, {"b": "c"}]}
        }]"#;
        let (_, streamed_a) = rows::<Artist>(artist_raw.as_bytes(), &[]).expect("stream artists");
        let parsed_a: Vec<Artist> =
            parse(serde_json::from_str(artist_raw).expect("value")).expect("parse");
        assert_eq!(streamed_a, parsed_a);
    }

    #[test]
    fn streaming_rows_reject_malformed_and_mismatched_json() {
        for bad in [
            r#"{"subsonic-response": null}"#,
            r#"{}"#,
            r#"{"subsonic-response": []}"#,
            r#"{"subsonic-response": {"status": "ok", "album": {"song": {"id": "1"}}}}"#,
            r#"{"subsonic-response": {"status": "ok", "album": {"song": [{"id": 123}]}}}"#,
            r#"{"subsonic-response": {"status": "ok", "album": {"song": [{"duration": "bad"}]}}}"#,
            r#"{"subsonic-response": {"status": "ok", "album": {"song": [null]}}}"#,
            r#"{"subsonic-response": {"status": "ok", "album": {}}, "subsonic-response": {}}"#,
        ] {
            let res = rows::<Song>(bad.as_bytes(), &["subsonic-response", "album", "song"]);
            assert!(res.is_err(), "accepted malformed json: {bad}");
        }
    }

    #[test]
    fn streaming_lyrics_rows_match_value_rows_and_ignore_extra_fields() {
        let raw = r#"[
            {
                "id": "s1\u2029x", "title": "Song", "artist": "Band",
                "participants": {"artist": [{"id": "a1", "name": "Band"}]},
                "replayGain": {"trackGain": -5.0}, "tags": {"genre": ["Rock"]},
                "lyrics": "[{\"offset\":500,\"line\":[{\"start\":1500,\"value\":\"Hi\"}]}]"
            },
            {"id": "s2", "lyrics": null, "duration": 180},
            {"id": "s3", "duration": 90},
            {"id": "s4", "lyrics": "plain text"},
            {"id": "s5", "lyrics": [{"line": [{"value": "raw array"}]}]},
            {"id": 99, "lyrics": "[{\"line\":[{\"value\":\"no id\"}]}]"}
        ]"#;
        let (_, streamed) = rows::<LyricsRow>(raw.as_bytes(), &[]).expect("stream lyrics");
        let (_, values) = rows::<Value>(raw.as_bytes(), &[]).expect("value lyrics");
        let got: Vec<_> = streamed
            .iter()
            .map(|r| (r.id.as_deref(), r.lyrics.as_deref()))
            .collect();
        let want: Vec<_> = values
            .iter()
            .map(|v| (v["id"].as_str(), v["lyrics"].as_str()))
            .collect();
        assert_eq!(got, want);
    }
}
