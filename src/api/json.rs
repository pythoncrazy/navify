use std::any::TypeId;
use std::{borrow::Cow, cell::Cell, fmt::Formatter, marker::PhantomData, mem::replace};

use anyhow::{Result, anyhow};
use serde::de::{DeserializeSeed, Error, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use super::models::RG_KEYS;
use super::pool::{intern, intern_list, intern_round};
use super::{Album, Artist, Data, Genre, Id, Playlist, Rg, Song};

thread_local! {
    static NATIVE: Cell<bool> = const { Cell::new(true) };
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
        let ar = map.get("artist").and_then(Value::as_str);
        if let (Some(Value::Array(all)), Some(ar)) = (map.get("artists"), ar)
            && all.len() > 1
            && let Some(j) = join_artists(ar, all.iter().filter_map(|a| a["name"].as_str()))
        {
            map.insert("artist".into(), j.into());
        }
        if let Some(Value::Object(gain)) = map.remove("replayGain") {
            map.extend(gain);
        }
    }
    if let Some(alt) = map.remove("createdAt")
        && map.get("created").is_none_or(|v| v.as_str() == Some(""))
    {
        map.insert("created".into(), alt);
    }
    map.iter_mut()
        .filter(|(k, _)| *k != "rules")
        .for_each(|(_, v)| normalize(v));
}

#[derive(Deserialize)]
struct Text<'a>(#[serde(borrow)] Cow<'a, str>);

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
    if let Some(Text(s)) = map.next_value()? {
        *dst = clean_cow(s).into();
    }
    Ok(())
}

fn put_pool<'de, A: MapAccess<'de>>(map: &mut A, dst: &mut Id) -> Result<(), A::Error> {
    if let Some(Text(s)) = map.next_value()? {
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
    at: Option<&mut Option<Cow<'de, str>>>,
) -> Result<(), A::Error> {
    match map.next_value::<Option<Loose<'de>>>()? {
        Some(Loose::Bool(v)) => *on = v,
        Some(Loose::Str(s)) => {
            *on = !s.is_empty();
            if let Some(dst) = at {
                *dst = Some(clean_cow(s));
            }
        }
        Some(Loose::Any(_)) => return Err(A::Error::custom("expected bool or string")),
        None => {}
    }
    Ok(())
}

fn pick<'a>((p, alt): (Option<Cow<'a, str>>, Option<Cow<'a, str>>)) -> Cow<'a, str> {
    p.filter(|s| !s.is_empty()).or(alt).unwrap_or_default()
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

    fn intern(self, id: &'a str, al: &'a str, dir: bool, round: bool) -> Id {
        let ([prev, a, hash], own, native) = (self.0, !self.1, NATIVE.with(Cell::get));
        let is_mf = |c: &str| c.is_empty() || (native && c.starts_with("mf-"));
        let album = !al.is_empty() && !dir && a.as_deref().is_none_or(is_mf);
        let owner = crate::theme::either(own && !album, id, al);
        let fb = (prev.is_none() && !owner.is_empty()).then_some(Cow::Borrowed(owner));
        let cover = a
            .filter(|c| !album && !c.is_empty())
            .or(fb)
            .map(|base| {
                if let Some(h) = hash.filter(|_| !(album && own)) {
                    return format!("{base}#{h}").into();
                }
                let fixed = native.then(|| match base.split_once('-') {
                    Some(("dc", r)) => r.split(':').next().map(str::to_owned),
                    Some(("al" | "ar" | "mf" | "pl", r)) => {
                        r.rsplit_once('_').map(|(i, h)| format!("{i}#{h}"))
                    }
                    _ => None,
                });
                fixed.flatten().map_or(base, Cow::Owned)
            })
            .or(prev);
        let c = cover.as_deref().unwrap_or("");
        if round { intern_round(c) } else { intern(c) }
    }
}

fn walk_map<'de, A: MapAccess<'de>>(
    map: &mut A,
    mut on_field: impl FnMut(&str, &mut A) -> Result<(), A::Error>,
) -> Result<Cover<'de>, A::Error> {
    let mut cov = Cover::default();
    while let Some(key) = map.next_key::<Cow<'de, str>>()? {
        if !cov.take(&key, map)? {
            on_field(&key, map)?;
        }
    }
    Ok(cov)
}

trait FromMap: Default {
    fn read_map<'de, A: MapAccess<'de>>(&mut self, map: &mut A) -> Result<(), A::Error>;
}

struct MapDe<T>(PhantomData<T>);

impl<'de, T: FromMap> Visitor<'de> for MapDe<T> {
    type Value = T;
    fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
        f.write_str("an object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<T, A::Error> {
        let mut out = T::default();
        out.read_map(&mut map)?;
        Ok(out)
    }
}

macro_rules! map_de {
    ($($t:ty),+) => {
        $(impl<'de> Deserialize<'de> for $t {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                d.deserialize_map(MapDe(PhantomData))
            }
        })+
    };
}

map_de!(Artist, Playlist, Album, Song, Rg, Genre);

fn put_rg<'de, A: MapAccess<'de>>(rg: &mut Rg, i: usize, m: &mut A) -> Result<(), A::Error> {
    rg.set(i, m.next_value()?);
    Ok(())
}

impl FromMap for Rg {
    fn read_map<'de, A: MapAccess<'de>>(&mut self, map: &mut A) -> Result<(), A::Error> {
        walk_map(map, |k, m| match RG_KEYS.iter().position(|&r| r == k) {
            Some(i) => put_rg(self, i, m),
            None => m.next_value::<IgnoredAny>().map(drop),
        })
        .map(drop)
    }
}

impl FromMap for Genre {
    fn read_map<'de, A: MapAccess<'de>>(&mut self, map: &mut A) -> Result<(), A::Error> {
        let mut name = (None, None);
        walk_map(map, |key, map| match key {
            "name" => put_str(map, &mut name.0),
            "value" => put_str(map, &mut name.1),
            _ => map.next_value::<IgnoredAny>().map(drop),
        })?;
        self.name = pick(name).into_owned();
        Ok(())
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

pub(super) fn lyrics_lines<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Vec<(Option<u64>, String)>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Line {
        Pair(Option<u64>, #[serde(deserialize_with = "clean_str")] String),
        Obj {
            start: Option<u64>,
            #[serde(default, deserialize_with = "clean_str")]
            value: String,
        },
    }
    let pair = |l| match l {
        Line::Pair(s, v) | Line::Obj { start: s, value: v } => (s, v),
    };
    Ok(or_default::<_, Vec<Line>>(d)?
        .into_iter()
        .map(pair)
        .collect())
}

impl FromMap for Artist {
    fn read_map<'de, A: MapAccess<'de>>(&mut self, map: &mut A) -> Result<(), A::Error> {
        let cov = walk_map(map, |key, map| match key {
            "id" => put_pool(map, &mut self.id),
            "name" => put_pool(map, &mut self.name),
            "albumCount" => read(map, &mut self.album_count),
            "songCount" => read(map, &mut self.song_count),
            "playCount" => read(map, &mut self.play_count),
            "starred" => read_star(map, &mut self.starred, None),
            "musicBrainzId" | "mbzArtistId" => put_str(map, &mut self.music_brainz_id),
            _ => map.next_value::<IgnoredAny>().map(drop),
        })?;
        self.cover = cov.intern(&self.id, "", false, true);
        Ok(())
    }
}

#[derive(Default, Deserialize)]
pub(super) struct Group {
    pub(super) artist: Option<Vec<Artist>>,
    albumartist: Option<Vec<Artist>>,
}

impl FromMap for Playlist {
    fn read_map<'de, A: MapAccess<'de>>(&mut self, map: &mut A) -> Result<(), A::Error> {
        let [mut owner, mut changed] = [const { (None::<Cow<'de, str>>, None) }; 2];
        let cov = walk_map(map, |key, map| match key {
            "id" => put_pool(map, &mut self.id),
            "name" => put_str(map, &mut self.name),
            "comment" => put_str(map, &mut self.comment),
            "owner" => put_str(map, &mut owner.0),
            "ownerName" => put_str(map, &mut owner.1),
            "public" => read(map, &mut self.public),
            "songCount" => read(map, &mut self.song_count),
            "duration" => read(map, &mut self.duration),
            "changed" => put_str(map, &mut changed.0),
            "updatedAt" => put_str(map, &mut changed.1),
            "rules" => read(map, &mut self.rules),
            _ => map.next_value::<IgnoredAny>().map(drop),
        })?;
        [self.owner, self.changed] = [owner, changed].map(|x| pick(x).into_owned());
        self.cover = cov.intern(&self.id, "", false, false);
        Ok(())
    }
}

#[derive(Default, Deserialize)]
struct AlbumTags {
    releasetype: Option<Vec<String>>,
    recordlabel: Option<Vec<String>>,
}

fn fix_artists(
    artists: &mut Vec<Artist>,
    artist: Option<&str>,
    artist_id: Option<&str>,
) -> Option<String> {
    let (artist, artist_id) = (artist.unwrap_or(""), artist_id.unwrap_or(""));
    match (artist.is_empty(), artists.len()) {
        (true, _) | (_, 1) => None,
        (_, 0) => {
            let cover = Cover::default().intern(artist_id, "", false, true);
            artists.push(Artist {
                id: intern(artist_id),
                name: intern(artist),
                cover,
                ..Default::default()
            });
            None
        }
        _ => join_artists(artist, artists.iter().map(|a| &*a.name)),
    }
}

impl FromMap for Album {
    fn read_map<'de, A: MapAccess<'de>>(&mut self, map: &mut A) -> Result<(), A::Error> {
        let [mut artist, mut artist_id, mut created] = [const { (None::<Cow<'de, str>>, None) }; 3];
        let (mut year, mut comp, mut date) = ((None::<u32>, None), (None::<bool>, None), None);
        let (mut mbz, mut types, mut rec) = (None::<Cow<'de, str>>, None, None::<Vec<Genre>>);
        let (mut tags, mut parts) = (AlbumTags::default(), Group::default());
        let (mut artists, mut album_artists) = (Vec::new(), None);
        let cov = walk_map(map, |key, map| match key {
            "id" => put_pool(map, &mut self.id),
            "name" => put_pool(map, &mut self.name),
            "artist" => put_str(map, &mut artist.0),
            "albumArtist" => put_str(map, &mut artist.1),
            "artistId" => put_str(map, &mut artist_id.0),
            "albumArtistId" => put_str(map, &mut artist_id.1),
            "year" => read(map, &mut year.0),
            "maxYear" => read(map, &mut year.1),
            "songCount" => read(map, &mut self.song_count),
            "duration" => read(map, &mut self.duration),
            "playCount" => read(map, &mut self.play_count),
            "starred" => read_star(map, &mut self.starred, None),
            "compilation" => read(map, &mut comp.0),
            "isCompilation" => read(map, &mut comp.1),
            "releaseTypes" => read(map, &mut types),
            "mbzAlbumType" => put_str(map, &mut mbz),
            "tags" => read(map, &mut tags),
            "labels" => read(map, &mut self.labels),
            "recordLabels" => read(map, &mut rec),
            "releaseDate" => read(map, &mut date),
            "created" => put_str(map, &mut created.0),
            "createdAt" => put_str(map, &mut created.1),
            "genre" => put_pool(map, &mut self.genre),
            "genres" => read(map, &mut self.genres),
            "artists" => read(map, &mut artists),
            "albumArtists" => read(map, &mut album_artists),
            "participants" => read(map, &mut parts),
            _ => map.next_value::<IgnoredAny>().map(drop),
        })?;
        let mut artists = parts.artist.unwrap_or(artists);
        let j = fix_artists(&mut artists, artist.0.as_deref(), artist_id.0.as_deref());
        artist.0 = j.map(Cow::Owned).or(artist.0);
        [self.artist, self.artist_id, self.created] =
            [artist, artist_id, created].map(|x| intern(&pick(x)));
        self.year = year.0.or(year.1).unwrap_or(0);
        self.compilation = comp.0.or(comp.1).unwrap_or(false);
        if let Some(d) = date {
            let d: Value = d;
            let n = |k| d[k].as_u64().filter(|&v| v > 0);
            let s = match (d.as_str(), n("year"), n("month"), n("day")) {
                (Some(s), ..) => clean_cow(s.into()),
                (_, Some(y), Some(m), Some(d)) => format!("{y:04}-{m:02}-{d:02}").into(),
                (_, Some(y), Some(m), None) => format!("{y:04}-{m:02}").into(),
                (_, Some(y), None, _) => format!("{y:04}").into(),
                _ => "".into(),
            };
            self.release_date = intern(&s);
        }
        let mbz = mbz.map(|s| s.split(['/', ';', ',']).map(|t| t.trim().into()).collect());
        self.release_types = types.or(tags.releasetype).or(mbz).unwrap_or_default();
        let label = |g: Genre| (!g.name.is_empty()).then_some(g.name);
        let rec = rec.map(|v| v.into_iter().filter_map(label).collect());
        if let Some(l) = tags.recordlabel.or(rec) {
            self.labels = l;
        }
        self.release_types
            .iter_mut()
            .chain(&mut self.labels)
            .for_each(|s| clean(s).into_iter().for_each(|c| *s = c));
        self.artists = intern_list(artists);
        self.album_artists = intern_list(parts.albumartist.or(album_artists).unwrap_or_default());
        self.cover = cov.intern(&self.id, "", false, false);
        Ok(())
    }
}

impl FromMap for Song {
    fn read_map<'de, A: MapAccess<'de>>(&mut self, map: &mut A) -> Result<(), A::Error> {
        let (mut stream_url, mut radio_name, mut explicit_status) = (None, None, None);
        let (mut starred_at, mut star_str, mut rg_nested, mut rg_alt) =
            (None, None, None::<Rg>, Rg::default());
        let (mut artists, mut parts) = (Vec::<Artist>::new(), Group::default());
        let mut cov = walk_map(map, |key, map| match key {
            "id" => put_str(map, &mut self.id),
            "title" => put_str(map, &mut self.title),
            "name" => put_str(map, &mut radio_name),
            "track" | "trackNumber" => read(map, &mut self.track),
            "discNumber" => read(map, &mut self.disc),
            "duration" => read(map, &mut self.duration),
            "album" => put_pool(map, &mut self.album),
            "albumId" => put_pool(map, &mut self.album_id),
            "artist" => put_pool(map, &mut self.artist),
            "artistId" => put_pool(map, &mut self.artist_id),
            "genre" => put_pool(map, &mut self.genre),
            "year" => read(map, &mut self.year),
            "samplingRate" | "sampleRate" => read(map, &mut self.sampling_rate),
            "bitRate" => read(map, &mut self.bit_rate),
            "suffix" => put_pool(map, &mut self.suffix),
            "playCount" => read(map, &mut self.play_count),
            "userRating" | "rating" => read(map, &mut self.user_rating),
            "starred" => read_star(map, &mut self.starred, Some(&mut star_str)),
            "starredAt" => put_str(map, &mut starred_at),
            "created" | "createdAt" => put_pool(map, &mut self.created),
            "isDir" => read(map, &mut self.is_dir),
            "explicit" => read(map, &mut self.explicit),
            "explicitStatus" => put_str(map, &mut explicit_status),
            "artists" => read(map, &mut artists),
            "participants" => read(map, &mut parts),
            "streamUrl" => put_str(map, &mut stream_url),
            "url" => put_str(map, &mut self.url),
            "replayGain" => read(map, &mut rg_nested),
            k if let Some(i) = RG_KEYS.iter().position(|&r| r == k) => put_rg(&mut self.rg, i, map),
            k if let Some(k) = k.strip_prefix("rg")
                && let Some(i) = RG_KEYS.iter().position(|r| r.eq_ignore_ascii_case(k)) =>
            {
                put_rg(&mut rg_alt, i, map)
            }
            _ => map.next_value::<IgnoredAny>().map(drop),
        })?;
        let keep = |a: &Vec<Artist>| !self.is_dir && !a.is_empty();
        let mut artists = parts.artist.filter(keep).unwrap_or(artists);
        let at = starred_at.or(star_str.filter(|_| !self.is_dir));
        if let Some(at) = at.filter(|s| !s.is_empty()) {
            self.starred_at = at.into();
        }
        if let Some(u) = stream_url {
            self.url = u.into();
            if let Some(name) = radio_name.filter(|_| !self.is_dir) {
                (self.title, cov.0[0]) = (name.into(), Some("".into()));
            }
        }
        if !self.is_dir {
            if let Some(j) = fix_artists(&mut artists, Some(&self.artist), Some(&self.artist_id)) {
                self.artist = intern(&j);
            }
            self.explicit = explicit_status.map_or(self.explicit, |e| e.starts_with('e'));
            self.rg = rg_nested.map_or(self.rg, |n| n.or(self.rg)).or(rg_alt);
        }
        self.artists = intern_list(artists);
        self.cover = cov.intern(&self.id, &self.album_id, self.is_dir, false);
        Ok(())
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

struct Rows<'a, T>(&'a [&'a str], &'a mut (Value, Vec<T>), &'a mut Value);

impl<'de, T: Data> DeserializeSeed<'de> for Rows<'_, T> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        if self.0.is_empty() {
            self.1.1 = or_default(d)?;
            return Ok(());
        }
        d.deserialize_any(self)
    }
}

impl<'de, T: Data> Visitor<'de> for Rows<'_, T> {
    type Value = ();
    fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
        f.write_str("an object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let [field, rest @ ..] = self.0 else {
            unreachable!()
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
}

fn unexpected(e: serde_json::Error) -> anyhow::Error {
    anyhow!("The server returned an unexpected response: {e}")
}

pub(crate) fn rows<T: Data>(body: &[u8], path: &[&str]) -> Result<(Value, Vec<T>)> {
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
