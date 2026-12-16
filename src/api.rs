use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashSet;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use anyhow::{Result, anyhow, ensure};
use bytes::Bytes;
pub(crate) use navify_audio::trim;
use serde::de::Error as _;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::fs;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Server {
    pub id: String,
    pub name: String,
    pub url: String,
    pub user: String,
    pub salt: String,
    pub token: String,
    pub jwt: String,
    pub native: bool,
    pub ext: Vec<String>,
}

#[derive(Clone)]
pub struct Session {
    pub server: Server,
    jwt: Arc<Mutex<String>>,
    http: reqwest::Client,
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Rg {
    #[serde(alias = "rgTrackGain", skip_serializing_if = "Option::is_none")]
    pub track_gain: Option<f32>,
    #[serde(alias = "rgAlbumGain", skip_serializing_if = "Option::is_none")]
    pub album_gain: Option<f32>,
    #[serde(alias = "rgTrackPeak", skip_serializing_if = "Option::is_none")]
    pub track_peak: Option<f32>,
    #[serde(alias = "rgAlbumPeak", skip_serializing_if = "Option::is_none")]
    pub album_peak: Option<f32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Genre {
    #[serde(alias = "value")]
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Artist {
    #[serde(deserialize_with = "pooled")]
    pub id: Id,
    #[serde(deserialize_with = "pooled")]
    pub name: Arc<str>,
    #[serde(deserialize_with = "round", skip_serializing_if = "str::is_empty")]
    pub cover: Arc<str>,
    #[serde(skip_serializing_if = "is_default")]
    pub album_count: u32,
    #[serde(skip_serializing_if = "is_default")]
    pub song_count: u32,
    #[serde(skip_serializing_if = "is_default")]
    pub play_count: u32,
    #[serde(skip_serializing_if = "is_default")]
    pub starred: bool,
    #[serde(alias = "mbzArtistId", skip_serializing_if = "is_default")]
    pub music_brainz_id: String,
}

type Pool = (
    hashbrown::HashMap<Arc<str>, ()>,
    hashbrown::HashSet<Arc<[Artist]>>,
);
tokio::task_local! { pub(crate) static POOL: RefCell<Pool>; }

fn intern(s: &str) -> Arc<str> {
    use hashbrown::hash_map::RawEntryMut;
    POOL.try_with(|p| {
        let pool = &mut p.borrow_mut().0;
        let hash = pool.hasher().hash_one(s);
        match pool.raw_entry_mut().from_hash(hash, |id| &**id == s) {
            RawEntryMut::Occupied(entry) => entry.key().clone(),
            RawEntryMut::Vacant(entry) => entry.insert_hashed_nocheck(hash, s.into(), ()).0.clone(),
        }
    })
    .unwrap_or_else(|_| s.into())
}

fn tight<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Arc<[Artist]>, D::Error> {
    let v = Vec::<Artist>::deserialize(d)?;
    let old = POOL.try_with(|p| p.borrow().1.get(&v[..]).cloned());
    let Ok(old) = old else { return Ok(v.into()) };
    Ok(old.unwrap_or_else(|| {
        let list: Arc<[Artist]> = v.into();
        POOL.with(|p| p.borrow_mut().1.insert(list.clone()));
        list
    }))
}

#[derive(Deserialize)]
struct Text<'a>(#[serde(borrow)] Cow<'a, str>);

fn pooled<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Arc<str>, D::Error> {
    Ok(intern(&Text::deserialize(d)?.0))
}

fn text<'de, D: serde::Deserializer<'de>, T: From<Cow<'de, str>>>(d: D) -> Result<T, D::Error> {
    Ok(Text::deserialize(d)?.0.into())
}

fn round<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Arc<str>, D::Error> {
    let Text(s) = Text::deserialize(d)?;
    Ok(if s.is_empty() || s.starts_with("o:") {
        intern(&s)
    } else {
        intern(&format!("o:{s}"))
    })
}

impl Artist {
    pub fn banner_key(&self) -> String {
        match self.music_brainz_id.as_str() {
            "" => format!("banner:{}", self.name),
            m => format!("banner:mb:{m}"),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Album {
    #[serde(deserialize_with = "pooled")]
    pub id: Id,
    #[serde(deserialize_with = "pooled")]
    pub name: Arc<str>,
    #[serde(
        alias = "albumArtist",
        deserialize_with = "pooled",
        skip_serializing_if = "is_default"
    )]
    pub artist: Arc<str>,
    #[serde(
        alias = "albumArtistId",
        deserialize_with = "pooled",
        skip_serializing_if = "is_default"
    )]
    pub artist_id: Id,
    #[serde(alias = "maxYear", skip_serializing_if = "is_default")]
    pub year: u32,
    #[serde(skip_serializing_if = "is_default")]
    pub song_count: u32,
    #[serde(skip_serializing_if = "is_default")]
    pub duration: f32,
    #[serde(skip_serializing_if = "is_default")]
    pub play_count: u32,
    #[serde(skip_serializing_if = "is_default")]
    pub starred: bool,
    #[serde(deserialize_with = "pooled", skip_serializing_if = "str::is_empty")]
    pub cover: Arc<str>,
    #[serde(alias = "isCompilation", skip_serializing_if = "is_default")]
    pub compilation: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub release_types: Vec<String>,
    #[serde(skip_serializing_if = "is_default")]
    #[serde(deserialize_with = "pooled")]
    pub release_date: Arc<str>,
    #[serde(alias = "createdAt", skip_serializing_if = "is_default")]
    #[serde(deserialize_with = "pooled")]
    pub created: Arc<str>,
    #[serde(skip_serializing_if = "is_default")]
    #[serde(deserialize_with = "pooled")]
    pub genre: Arc<str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub genres: Vec<Genre>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(deserialize_with = "tight", skip_serializing_if = "<[_]>::is_empty")]
    pub artists: Arc<[Artist]>,
    #[serde(deserialize_with = "tight", skip_serializing_if = "<[_]>::is_empty")]
    pub album_artists: Arc<[Artist]>,
}

impl Album {
    pub(crate) fn by(&self, id: &str) -> bool {
        self.artist_id.as_ref() == id || self.album_artists.iter().any(|a| *a.id == *id)
    }

    pub(crate) fn genre_names(&self) -> impl Iterator<Item = &str> {
        self.genres.iter().map(|g| &*g.name).chain([&*self.genre])
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Song {
    #[serde(deserialize_with = "text")]
    pub id: Id,
    #[serde(deserialize_with = "text")]
    pub title: Box<str>,
    #[serde(alias = "trackNumber", skip_serializing_if = "is_default")]
    pub track: u32,
    #[serde(rename = "discNumber", skip_serializing_if = "is_default")]
    pub disc: u32,
    #[serde(skip_serializing_if = "is_default")]
    pub duration: f32,
    #[serde(deserialize_with = "pooled", skip_serializing_if = "str::is_empty")]
    pub album: Arc<str>,
    #[serde(deserialize_with = "pooled", skip_serializing_if = "str::is_empty")]
    pub album_id: Arc<str>,
    #[serde(deserialize_with = "pooled", skip_serializing_if = "str::is_empty")]
    pub artist: Arc<str>,
    #[serde(deserialize_with = "pooled", skip_serializing_if = "str::is_empty")]
    pub artist_id: Id,
    #[serde(deserialize_with = "pooled", skip_serializing_if = "str::is_empty")]
    pub genre: Arc<str>,
    #[serde(skip_serializing_if = "is_default")]
    pub year: u32,
    #[serde(alias = "sampleRate", skip_serializing_if = "is_default")]
    pub sampling_rate: u32,
    #[serde(skip_serializing_if = "is_default")]
    pub bit_rate: u32,
    #[serde(deserialize_with = "pooled", skip_serializing_if = "str::is_empty")]
    pub suffix: Arc<str>,
    #[serde(skip_serializing_if = "is_default")]
    pub play_count: u32,
    #[serde(alias = "rating", skip_serializing_if = "is_default")]
    pub user_rating: u8,
    #[serde(skip_serializing_if = "is_default")]
    pub starred: bool,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub starred_at: Box<str>,
    #[serde(alias = "createdAt", skip_serializing_if = "str::is_empty")]
    pub created: Box<str>,
    #[serde(deserialize_with = "pooled", skip_serializing_if = "str::is_empty")]
    pub cover: Arc<str>,
    #[serde(skip_serializing_if = "is_default")]
    pub is_dir: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub explicit: bool,
    #[serde(deserialize_with = "tight", skip_serializing_if = "<[_]>::is_empty")]
    pub artists: Arc<[Artist]>,
    #[serde(alias = "streamUrl", skip_serializing_if = "str::is_empty")]
    pub url: Box<str>,
    #[serde(flatten)]
    pub rg: Rg,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Playlist {
    #[serde(deserialize_with = "text")]
    pub id: Id,
    pub name: String,
    #[serde(skip_serializing_if = "is_default")]
    pub comment: String,
    #[serde(alias = "ownerName", skip_serializing_if = "is_default")]
    pub owner: String,
    #[serde(skip_serializing_if = "is_default")]
    pub public: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub song_count: u32,
    #[serde(skip_serializing_if = "is_default")]
    pub duration: f32,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub cover: Arc<str>,
    #[serde(alias = "updatedAt", skip_serializing_if = "is_default")]
    pub changed: String,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub rules: Value,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Info {
    #[serde(skip_serializing_if = "is_default")]
    pub biography: String,
    #[serde(rename = "similarArtist", skip_serializing_if = "Vec::is_empty")]
    pub similar: Vec<Artist>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Lyrics {
    pub synced: bool,
    pub offset: i64,
    #[serde(rename = "line")]
    pub lines: Vec<(Option<u64>, String)>,
}

pub type Trio = (Vec<Artist>, Vec<Album>, Vec<Song>);
type Paged<T> = Result<(Vec<T>, usize)>;
type Q<'a> = [(&'a str, &'a str)];

pub trait Data: DeserializeOwned + Default {}
impl<T: DeserializeOwned + Default> Data for T {}

const SORTS: [[&str; 4]; 11] = [
    ["recent", "recent", "play_date", "play_date"],
    ["newest", "newest", "recently_added", "created_at"],
    ["frequent", "frequent", "play_count", "play_count"],
    ["random", "random", "random", "random"],
    ["name", "alphabeticalByName", "name", "title"],
    ["artist", "alphabeticalByArtist", "album_artist", "artist"],
    ["album", "alphabeticalByName", "name", "album"],
    ["starred", "starred", "starred_at", "starred_at"],
    ["year", "byYear", "max_year", "year"],
    ["genre", "byGenre", "genre", "genre"],
    ["rating", "highest", "rating", "rating"],
];

fn normalize(v: &mut Value) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(normalize),
        Value::Object(m) => {
            m.retain(|_, v| !v.is_null());
            if let Some(Value::Object(mut p)) = m.remove("participants") {
                for (role, key) in [("artist", "artists"), ("albumartist", "albumArtists")] {
                    m.extend(p.remove(role).map(|l| (key.to_string(), l)));
                }
            }
            if !m.contains_key("artists")
                && let (Some(id), Some(name)) = (m.get("artistId"), m.get("artist"))
                && id.is_string()
                && name.is_string()
            {
                m.insert("artists".into(), json!([{"id": id, "name": name}]));
            }
            if let (Some(Value::Array(all)), Some(Value::String(text))) =
                (m.get("artists"), m.get("artist"))
                && all.len() > 1
            {
                let names: Vec<_> = all.iter().filter_map(|a| a["name"].as_str()).collect();
                let joined = |s: &&str| names.join(s) == *text;
                if ["/", " / ", "; ", ";", " \u{2022} "].iter().any(joined) {
                    m.insert("artist".into(), names.join(", ").into());
                }
            }
            if let Some(Value::String(s)) = m.remove("explicitStatus") {
                m.insert("explicit".into(), s.starts_with('e').into());
            }
            if let Some(Value::Object(rg)) = m.remove("replayGain") {
                m.extend(rg);
            }
            let tags = m.get("tags").and_then(|t| t.get("releasetype")).cloned();
            let mbz = m.get("mbzAlbumType").and_then(Value::as_str).map(|t| {
                let types = t.split(['/', ';', ',']);
                types.map(|x| Value::from(x.trim())).collect()
            });
            if let Some(t) = tags.or(mbz).filter(|_| !m.contains_key("releaseTypes")) {
                m.insert("releaseTypes".into(), t);
            }
            let tags = m.get("tags").and_then(|t| t.get("recordlabel")).cloned();
            let named = m.remove("recordLabels").and_then(|v| match v {
                Value::Array(a) => Some(a.iter().filter_map(|l| l.get("name").cloned()).collect()),
                _ => None,
            });
            m.extend(tags.or(named).map(|l| ("labels".to_string(), l)));
            if let Some(Value::Object(d)) = m.get("releaseDate") {
                let n = |k| d.get(k).and_then(Value::as_u64).unwrap_or_default();
                let parts = [n("year"), n("month"), n("day")];
                let parts = parts.iter().take_while(|&&v| v > 0).enumerate();
                let parts = parts.map(|(i, v)| format!("{v:0w$}", w = [4, 2][i.min(1)]));
                let date = parts.collect::<Vec<_>>().join("-");
                m.insert("releaseDate".into(), date.into());
            }
            if let Some(s) = m.get_mut("starred").filter(|s| !s.is_boolean()) {
                let at = std::mem::replace(s, s.as_str().is_some_and(|s| !s.is_empty()).into());
                m.entry("starredAt").or_insert(at);
            }
            if let Some(Value::Array(lines)) = m.get_mut("line") {
                for l in lines.iter_mut().filter(|l| l.is_object()) {
                    *l = json!([l["start"], l["value"].as_str().unwrap_or_default()]);
                }
            }
            if m.contains_key("streamUrl")
                && let Some(n) = m.remove("name")
            {
                m.extend([("title".into(), n), ("cover".into(), "".into())]);
            }
            let album = m
                .get("albumId")
                .and_then(Value::as_str)
                .is_some_and(|a| !a.is_empty());
            let nd = m.get("coverArt").and_then(Value::as_str);
            let nd = nd.is_none_or(|c| c.starts_with("mf-"));
            if album && nd && m.get("isDir") != Some(&true.into()) {
                if m.insert("hasCoverArt".into(), false.into()) != Some(false.into()) {
                    m.remove("imageHash");
                }
                m.remove("coverArt");
            }
            let has = m.get("hasCoverArt") != Some(&false.into());
            let id = m.get(["albumId", "id"][usize::from(has)]).cloned();
            let (id, hash) = (id.filter(Value::is_string), m.remove("imageHash"));
            let id = id.filter(|_| !m.contains_key("cover"));
            if let Some(c) = m.remove("coverArt").filter(|c| c != "").or(id) {
                let nd = |c: &str| {
                    let (k, rest) = c.split_once('-')?;
                    if k == "dc" {
                        return rest.split(':').next().map(Value::from);
                    }
                    let (id, h) = rest.rsplit_once('_')?;
                    matches!(k, "al" | "ar" | "mf" | "pl").then(|| format!("{id}#{h}").into())
                };
                let c = match (c.as_str(), hash.as_ref().and_then(Value::as_str)) {
                    (Some(c), Some(h)) => format!("{c}#{h}").into(),
                    (Some(c), None) => nd(c).unwrap_or_else(|| c.into()),
                    _ => c,
                };
                m.insert("cover".into(), c);
            }
            for (key, child) in m {
                if key != "rules" && matches!(child, Value::Array(_) | Value::Object(_)) {
                    normalize(child);
                }
            }
        }
        _ => {}
    }
}

fn failed(v: &mut Value) -> Result<()> {
    let e = take(v, "error");
    let msg = match e["code"].as_u64().unwrap_or_default() {
        40 => "Wrong username or password.",
        41 => "The server does not allow token authentication.",
        50 => "You do not have permission for this action.",
        _ => e["message"].as_str().unwrap_or("Unknown error."),
    };
    ensure!(
        v["status"] != "failed",
        "The server reported error {}: {msg}",
        e["code"]
    );
    Ok(())
}

struct Rows<'a, T>(&'a [&'a str], &'a mut Value, &'a mut Vec<T>);

impl<'de, T: Data> serde::de::DeserializeSeed<'de> for Rows<'_, T> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de, T: Data> serde::de::Visitor<'de> for Rows<'_, T> {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(if self.0.is_empty() {
            "a list"
        } else {
            "an object"
        })
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let [field, rest @ ..] = self.0 else {
            return Err(A::Error::custom("Expected a list."));
        };
        let mut response = Value::Null;
        let mut found = false;
        while let Some(k) = map.next_key::<String>()? {
            if k == *field {
                if found {
                    return Err(A::Error::custom("The server repeated a field."));
                }
                found = true;
                map.next_value_seed(Rows(rest, &mut *self.1, &mut *self.2))?;
            } else if rest.is_empty() {
                self.1[k] = map.next_value()?;
            } else if rest.len() == 1 && matches!(k.as_str(), "status" | "error") {
                response[k] = map.next_value()?;
            } else {
                map.next_value::<serde::de::IgnoredAny>()?;
            }
        }
        if rest.len() == 2 && !found {
            return Err(A::Error::custom("The server response is missing."));
        }
        if rest.len() == 1 {
            failed(&mut response).map_err(A::Error::custom)?;
        }
        Ok(())
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<(), E> {
        if self.0.len() > 1 {
            return Err(E::custom("Expected a server response."));
        }
        Ok(())
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        if !self.0.is_empty() {
            return Err(A::Error::custom("Expected an object."));
        }
        while let Some(mut v) = seq.next_element::<Value>()? {
            normalize(&mut v);
            self.2
                .push(serde_json::from_value(v).map_err(A::Error::custom)?);
        }
        Ok(())
    }
}

fn rows<T: Data>(body: &[u8], path: &[&str]) -> Result<(Value, Vec<T>)> {
    let mut de = serde_json::Deserializer::from_slice(body);
    let (mut meta, mut list) = (Value::Null, Vec::new());
    let read = serde::de::DeserializeSeed::deserialize(Rows(path, &mut meta, &mut list), &mut de);
    read.and_then(|()| de.end())
        .map_err(|e| anyhow!("The server returned an unexpected response: {e}"))?;
    Ok((meta, list))
}

type Index = (String, Vec<u32>);

pub type Id = Arc<str>;

pub type Hay = [Index; 3];

pub(crate) fn off<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> impl Future<Output = T> + Send {
    let work = tokio::task::spawn_blocking(f);
    async {
        match work.await {
            Ok(v) => v,
            Err(e) if e.is_cancelled() => std::future::pending().await,
            Err(e) => std::panic::resume_unwind(e.into_panic()),
        }
    }
}

fn append_folded(out: &mut String, s: &str) {
    let start = out.len();
    let mut put = |c: char| match c {
        'ß' => out.push_str("ss"),
        'æ' => out.push_str("ae"),
        'œ' => out.push_str("oe"),
        'þ' => out.push_str("th"),
        'ø' => out.push('o'),
        'đ' | 'ð' => out.push('d'),
        'ł' => out.push('l'),
        'ı' => out.push('i'),
        'ς' => out.push('σ'),
        _ if c.is_alphanumeric() || matches!(c, '\u{3099}' | '\u{309a}') => out.push(c),
        _ if c.is_whitespace() && out.len() > start && !out.ends_with(' ') => out.push(' '),
        _ => {}
    };
    if s.is_ascii() {
        s.chars().for_each(|c| put(c.to_ascii_lowercase()));
    } else {
        icu_normalizer::DecomposingNormalizerBorrowed::new_nfkd()
            .normalize_iter(s.chars())
            .flat_map(char::to_lowercase)
            .for_each(put);
    }
    if out.len() == start {
        out.extend(s.split_whitespace().flat_map(|w| [w, " "]));
    }
    if out.len() > start && out.ends_with(' ') {
        out.pop();
    }
}

pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    append_folded(&mut out, s);
    out
}

pub fn hay((artists, albums, songs): &Trio) -> Hay {
    fn index<'a>(rows: impl Iterator<Item = (&'a str, &'a str, &'a str)>) -> Index {
        let mut ends = Vec::with_capacity(rows.size_hint().0);
        let mut text = String::new();
        for (name, artist, album) in rows {
            append_folded(&mut text, name);
            text.push('\n');
            append_folded(&mut text, artist);
            text.push(' ');
            append_folded(&mut text, album);
            ends.push(text.len() as u32);
        }
        text.shrink_to_fit();
        (text, ends)
    }
    [
        index(artists.iter().map(|a| (&*a.name, "", ""))),
        index(albums.iter().map(|a| (&*a.name, &*a.artist, ""))),
        index(songs.iter().map(|s| (&*s.title, &*s.artist, &*s.album))),
    ]
}

pub(crate) fn top<T>(
    rows: &[T],
    n: usize,
    ranks: impl Iterator<Item = Option<u8>>,
    plays: impl Fn(&T) -> u32,
) -> impl Iterator<Item = usize> {
    let mut hits = std::collections::BinaryHeap::new();
    for (i, (row, rank)) in rows.iter().zip(ranks).enumerate() {
        let Some(rank) = rank else { continue };
        let key = (rank, std::cmp::Reverse(plays(row)), i);
        if hits.len() < n {
            hits.push(key);
        } else if let Some(mut worst) = hits.peek_mut()
            && key < *worst
        {
            *worst = key;
        }
    }
    hits.into_sorted_vec().into_iter().map(|(_, _, i)| i)
}

pub fn rank(all: &str, q: &str) -> Option<u8> {
    if let Some(rest) = all.strip_prefix(q) {
        return Some(u8::from(!(rest.is_empty() || rest.starts_with('\n'))));
    }
    if !q.split(' ').all(|w| all.contains(w)) {
        return None;
    }
    let name = all.split('\n').next().unwrap_or_default();
    let starts = |w: &str| {
        let mut at = name.match_indices(w).map(|m| m.0);
        at.any(|i| i == 0 || name.as_bytes()[i - 1] == b' ')
    };
    Some(match () {
        _ if starts(q) => 2,
        _ if q.split(' ').all(starts) => 3,
        _ => 4 + u8::from(!name.contains(q)),
    })
}

pub fn find((artists, albums, songs): &Trio, hay: &Hay, query: &str, n: usize) -> Trio {
    let q = fold(query);
    if q.is_empty() || n == 0 {
        return Trio::default();
    }
    let (q, word) = (&*q, q.rsplit(' ').next().unwrap_or_default());
    let ranks = |i: usize| {
        let (text, ends) = &hay[i];
        let ends = if text.contains(word) { &ends[..] } else { &[] };
        ends.iter().scan(0u32, move |start, &end| {
            let row = &text[*start as usize..end as usize];
            *start = end;
            Some(rank(row, q))
        })
    };
    (
        top(artists, n, ranks(0), |a| a.album_count)
            .map(|i| artists[i].clone())
            .collect(),
        top(albums, n, ranks(1), |a| a.play_count)
            .map(|i| albums[i].clone())
            .collect(),
        top(songs, n, ranks(2), |s| s.play_count)
            .map(|i| songs[i].clone())
            .collect(),
    )
}

pub fn parse<T: Data>(mut v: Value) -> Result<T> {
    normalize(&mut v);
    let e = |e| anyhow!("The server returned an unexpected response: {e}");
    let v = serde_json::from_value::<Option<T>>(v).map_err(e)?;
    Ok(v.unwrap_or_default())
}

fn net_err(e: reqwest::Error) -> anyhow::Error {
    anyhow!(match () {
        _ if e.is_timeout() => "The request timed out.",
        _ if e.is_connect() => "Could not connect to the server.",
        _ if e.is_redirect() => "The server redirected the request.",
        _ => "The request failed.",
    })
}

fn pairs(q: &Value) -> impl Iterator<Item = (&str, String)> {
    let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
    let all = q.as_object().into_iter().flatten();
    all.flat_map(move |(k, v)| {
        let vs = v.as_array().map_or(std::slice::from_ref(v), Vec::as_slice);
        let vs = vs.iter().filter(|v| !v.is_null());
        vs.map(move |v| (k.as_str(), text(v)))
    })
}

fn bulk(method: &str) -> bool {
    matches!(
        method,
        "savePlayQueue"
            | "savePlayQueueByIndex"
            | "createPlaylist"
            | "updatePlaylist"
            | "star"
            | "unstar"
    )
}

fn sort_row(sort: &str) -> &'static [&'static str; 4] {
    SORTS.iter().find(|r| r[0] == sort).expect("a known sort")
}

fn sorted(sort: &str, col: usize, off: usize, n: usize) -> Value {
    let asc = matches!(sort, "name" | "artist" | "album" | "genre" | "year");
    let order = if asc { "ASC" } else { "DESC" };
    let mut q =
        json!({"_sort": sort_row(sort)[col], "_order": order, "_start": off, "_end": off + n});
    if sort == "random" {
        static SEED: LazyLock<u64> = LazyLock::new(|| RandomState::new().hash_one(0));
        q["seed"] = SEED.to_string().into();
    }
    let only = match (sort, col) {
        ("starred", _) => "starred",
        ("rating", _) => "has_rating",
        ("recent" | "frequent", 2) => "recently_played",
        _ => return q,
    };
    q[only] = true.into();
    q
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Session({})", self.server.id)
    }
}

impl Session {
    pub fn client() -> reqwest::Client {
        static HTTP: OnceLock<reqwest::Client> = OnceLock::new();
        HTTP.get_or_init(|| {
            #[expect(deprecated, reason = "Use ring without a second TLS provider")]
            let _ = rustls::crypto::ring::default_provider().install_default();
            let (ua, t) = (
                concat!("navify/", env!("CARGO_PKG_VERSION")),
                Duration::from_secs,
            );
            let same = reqwest::redirect::Policy::custom(|a| {
                let first = &a.previous()[0];
                let private = ["/api/", "/auth/"].iter().any(|p| first.path().contains(p))
                    || first.path().rsplit('/').next().is_some_and(bulk);
                match private && first.origin() != a.url().origin() {
                    true => a.stop(),
                    false => reqwest::redirect::Policy::default().redirect(a),
                }
            });
            let b = reqwest::Client::builder().user_agent(ua).redirect(same);
            let b = b.referer(false);
            let b = b.connect_timeout(t(10)).read_timeout(t(30));
            b.build().expect("HTTP client")
        })
        .clone()
    }

    pub fn new(server: Server) -> Self {
        let (jwt, http) = (Arc::new(Mutex::new(server.jwt.clone())), Self::client());
        Self { server, jwt, http }
    }

    pub fn same(&self, o: &Session) -> bool {
        Arc::ptr_eq(&self.jwt, &o.jwt)
    }

    pub fn renew(&mut self, new: Server) {
        *self.jwt.lock().expect("JWT lock") = new.jwt.clone();
        let old = &mut self.server;
        (old.salt, old.token, old.jwt) = (new.salt, new.token, new.jwt);
    }

    pub fn jwt(&self) -> String {
        self.jwt.lock().expect("JWT lock").clone()
    }

    pub async fn login(url: &str, user: &str, pass: &str) -> Result<Session> {
        let url = url.trim().split(['#', '?']).next().unwrap_or_default();
        let url = url.trim_end_matches('/');
        let url = url.strip_suffix("/app").unwrap_or(url);
        let mut url = format!("{}{url}", if url.contains("://") { "" } else { "https://" });
        let mut parsed = reqwest::Url::parse(&url).ok();
        if let Some(u) = parsed
            .as_mut()
            .filter(|u| u.has_authority() && u.username() != "")
        {
            let _ = (u.set_username(""), u.set_password(None));
            url = u.as_str().trim_end_matches('/').into();
        }
        let host = parsed.as_ref().and_then(reqwest::Url::host_str);
        let name = host.ok_or_else(|| anyhow!("The server address is not valid."))?;
        let [a, b] = [1, 2].map(|n| RandomState::new().hash_one(n));
        let salt = format!("{a:016x}{b:016x}");
        let digest = md5::compute(format!("{pass}{salt}"));
        let id = BuildHasherDefault::<DefaultHasher>::default().hash_one((&url, user));
        let mut s = Session::new(Server {
            id: format!("{id:016x}"),
            name: name.to_string(),
            user: user.to_string(),
            token: format!("{digest:x}"),
            url,
            salt,
            ..Server::default()
        });
        let ping_url = s.url("ping", &Value::Null);
        let probe = s.http.get(&ping_url).send().await.map_err(net_err)?;
        let mut end = probe.url().clone();
        let has_query = end.query() == ping_url.split_once('?').map(|p| p.1);
        end.set_query(None);
        if let Some(base) = end.as_str().strip_suffix("/rest/ping") {
            s.server.url = base.into();
        }
        let ping = if has_query {
            Self::response(probe).await?
        } else {
            s.get::<Value>("ping", (), "").await?
        };
        let ext = async {
            match ping["openSubsonic"] == true {
                true => s.extensions().await,
                false => Ok(Vec::new()),
            }
        };
        let native = async {
            if ping["type"] != "navidrome" {
                return Ok(Value::Null);
            }
            let body = json!({"username": user, "password": pass});
            let req = s.http.post(format!("{}/auth/login", s.server.url));
            let res = req.json(&body).send().await.map_err(net_err)?;
            let (ok, status) = (res.status().is_success(), res.status().as_u16());
            if !ok && status != 401 {
                return Ok(Value::Null);
            }
            let body: Value = res.json().await.unwrap_or_default();
            let refused = "The server refused the login. Check the username and password.";
            ensure!(ok, "{}", body["message"].as_str().unwrap_or(refused));
            Ok(body)
        };
        let (ext, body) = tokio::try_join!(ext, native)?;
        s.server.ext = ext;
        if body.is_null() {
            return Ok(s);
        }
        let get = |k: &str| match body[k].as_str() {
            Some(t) if !t.is_empty() => Ok(t.to_string()),
            _ => Err(anyhow!("The server login response has no {k}.")),
        };
        (s.server.salt, s.server.token) = (get("subsonicSalt")?, get("subsonicToken")?);
        (s.server.jwt, s.server.native) = (get("token")?, true);
        Ok(Session::new(s.server))
    }

    fn api_url(&self, method: &str, q: &Value) -> reqwest::Url {
        let (s, url) = (&self.server, format!("{}/rest/{method}", self.server.url));
        let auth = [
            ("c", "navify"),
            ("f", "json"),
            ("s", s.salt.as_str()),
            ("t", s.token.as_str()),
            ("u", s.user.as_str()),
            ("v", "1.16.1"),
        ];
        let mut url = reqwest::Url::parse_with_params(&url, auth).expect("the server URL is valid");
        url.query_pairs_mut().extend_pairs(pairs(q));
        url
    }

    pub fn url(&self, method: &str, q: &Value) -> String {
        self.api_url(method, q).into()
    }

    async fn response(res: reqwest::Response) -> Result<Value> {
        let status = res.status().as_u16();
        let invalid = || match status < 300 {
            true => anyhow!("The server returned an invalid response."),
            false => anyhow!("The server returned HTTP {status}."),
        };
        let mut v: Value = res.json().await.map_err(|_| invalid())?;
        let mut v = take(&mut v, "subsonic-response");
        ensure!(v.is_object(), invalid());
        failed(&mut v)?;
        ensure!(status < 300, invalid());
        Ok(v)
    }

    async fn send(&self, method: &str, url: reqwest::Url) -> Result<Value> {
        let req = if bulk(method) && self.server.ext.iter().any(|e| e == "formPost") {
            let url = String::from(url);
            let at = url.find('?').expect("the URL has API parameters");
            self.http
                .post(&url[..at])
                .header(
                    reqwest::header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                )
                .body(Bytes::from(url).slice(at + 1..))
        } else {
            self.http.get(url)
        };
        Self::response(req.send().await.map_err(net_err)?).await
    }

    async fn get<T: Data>(&self, method: &str, q: impl Into<Value>, ptr: &str) -> Result<T> {
        parse(self.raw(method, q.into(), ptr).await?)
    }

    async fn raw(&self, method: &str, q: Value, ptr: &str) -> Result<Value> {
        let mut v = self.send(method, self.api_url(method, &q)).await?;
        Ok(v.pointer_mut(ptr).map(Value::take).unwrap_or_default())
    }

    async fn list<T: Data>(
        &self,
        method: &str,
        q: Value,
        [kind, key]: [&str; 2],
    ) -> Result<(Value, Vec<T>)> {
        let res = self
            .http
            .get(self.api_url(method, &q))
            .send()
            .await
            .map_err(net_err)?;
        if !res.status().is_success() {
            return Self::response(res).await.map(|v| (v, Vec::new()));
        }
        let body = res.bytes().await.map_err(net_err)?;
        let (meta, mut items) = rows(&body, &["subsonic-response", kind, key])?;
        items.shrink_to_fit();
        Ok((meta, items))
    }

    async fn pages<T: Data>(
        &self,
        method: &str,
        fields: [&str; 2],
        mut n: usize,
        mut max: usize,
        q: impl Fn(usize, usize) -> Value,
        id: fn(&T) -> &str,
    ) -> Result<Vec<T>> {
        let page = async |off: usize, n: usize| {
            self.list::<T>(method, q(off, n), fields).await.map(|r| r.1)
        };
        let mut all = Vec::new();
        let mut starts = HashSet::new();
        let mut batch = 1;
        loop {
            let next = (0..batch).map(|i| page(all.len() + i * n, n));
            let next = iced::futures::future::try_join_all(next).await?;
            batch = 4;
            for rows in next {
                let Some(first) = rows.first() else {
                    all.shrink_to_fit();
                    return Ok(all);
                };
                ensure!(
                    starts.insert(id(first).to_owned()),
                    "The server repeated a page."
                );
                let len = rows.len();
                all.extend(rows);
                if len != n {
                    max = len.min(max);
                    batch = 1;
                    break;
                }
            }
            n = max.min(n * 2);
        }
    }

    async fn nd<T: Data>(&self, path: &str, q: impl Into<Value>) -> Result<(Vec<T>, usize)> {
        let (url, mut q) = (format!("{}/api/{path}", self.server.url), q.into());
        if matches!(path, "album" | "song" | "artist") {
            q["missing"] = false.into();
        }
        let url = reqwest::Url::parse_with_params(&url, pairs(&q))?;
        let req = self.http.get(url);
        let req = req.header("x-nd-authorization", format!("Bearer {}", self.jwt()));
        let res = req.send().await.map_err(net_err)?;
        let header = |k| res.headers().get(k).and_then(|v| v.to_str().ok());
        if let Some(t) = header("x-nd-authorization").filter(|t| !t.is_empty()) {
            *self.jwt.lock().expect("JWT lock") = t.to_string();
        }
        let total = header("x-total-count").and_then(|v| v.parse().ok());
        let status = res.status().as_u16();
        if status == 401 {
            let msg = "The server session expired. Log in again.";
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, msg).into());
        }
        let http = format!("The server returned HTTP {status}.");
        ensure!(res.status().is_success(), http);
        let body = res.bytes().await.map_err(net_err)?;
        let result = rows(&body, &[]);
        if body.len() > 1 << 20 {
            drop(body);
            trim();
        }
        Ok((result?.1, total.unwrap_or_default()))
    }

    async fn act(&self, method: &str, q: impl Into<Value>) -> Result<()> {
        self.raw(method, q.into(), "").await.map(drop)
    }

    async fn detail<T: Data, U: Data>(&self, kind: &str, id: &str, k: &str) -> Result<(T, Vec<U>)> {
        let method = format!("get{}{}", kind[..1].to_uppercase(), &kind[1..]);
        let (meta, list) = self.list(&method, json!({"id": id}), [kind, k]).await?;
        Ok((parse(meta)?, list))
    }

    async fn index(&self, method: &str, ptr: &str) -> Result<Vec<Artist>> {
        let v = self.raw(method, ().into(), ptr).await?;
        let groups = match v {
            Value::Array(a) => a,
            Value::Null => return Ok(Vec::new()),
            _ => anyhow::bail!("The server returned an unexpected response."),
        };
        let mut artists = Vec::new();
        for mut group in groups {
            artists.extend(parse::<Vec<Artist>>(take(&mut group, "artist"))?);
        }
        Ok(artists)
    }

    async fn trio(&self, method: &str, q: Value, kind: &str) -> Result<Trio> {
        let (mut v, songs) = self.list(method, q, [kind, "song"]).await?;
        Ok((
            parse(take(&mut v, "artist"))?,
            parse(take(&mut v, "album"))?,
            songs,
        ))
    }

    pub fn stream_url(&self, song: &Song, format: Option<&str>, br: u32) -> (String, bool) {
        if !song.url.is_empty() {
            return (song.url.to_string(), true);
        }
        let q = json!({"id": song.id, "format": format, "maxBitRate": (br > 0).then_some(br)});
        let same = format.is_none_or(|f| f == "raw" || f == &*song.suffix);
        let transcoded = !same || (br > 0 && (song.bit_rate == 0 || br < song.bit_rate));
        (self.url("stream", &q), transcoded)
    }

    pub fn cover_file(&self, id: &str, size: u32) -> PathBuf {
        let id = cover_id(id);
        let name = format!("{}-{size}", id.replace([':', '/', '\\', '#'], "_"));
        cache_dir("covers").join(&self.server.id).join(name)
    }

    pub async fn cover(&self, id: &str, size: u32) -> Result<Bytes> {
        let file = self.cover_file(id, size);
        if let Ok(b) = fs::read(&file).await
            && !b.is_empty()
        {
            return Ok(b.into());
        }
        let id = cover_id(id);
        let url = match id.starts_with("https://") {
            true => id.to_string(),
            false => {
                let id = id.split('#').next();
                self.url("getCoverArt", &json!({"id": id, "size": size}))
            }
        };
        let res = self.http.get(url).send().await.map_err(net_err)?;
        let status = res.status().as_u16();
        let http = format!("The server returned HTTP {status} for cover art.");
        ensure!(status < 300, http);
        let kind = res.headers().get(reqwest::header::CONTENT_TYPE);
        let kind = kind.and_then(|k| k.to_str().ok()).unwrap_or_default();
        let text = ["json", "xml", "text"].iter().any(|t| kind.contains(t));
        ensure!(!text, "The server did not return a cover image.");
        let b = res.bytes().await.map_err(net_err)?;
        ensure!(!b.is_empty(), "The server returned an empty cover image.");
        let save = b.clone();
        let _ = off(move || crate::config::write(&file, &save, false)).await;
        Ok(b)
    }

    pub(crate) async fn album_page(
        &self,
        sort: &str,
        filter: &Q<'_>,
        off: usize,
        n: usize,
        fill: bool,
    ) -> Paged<Album> {
        if self.server.native {
            let mut q = sorted(sort, 2, off, n);
            filter.iter().for_each(|&(k, v)| q[k] = v.into());
            return self.nd("album", q).await;
        }
        let genre = filter.iter().any(|f| f.0 == "genre");
        let t = if genre { "byGenre" } else { sort_row(sort)[1] };
        let y = t == "byYear";
        let load = |at: usize, size: usize| async move {
            let mut q = json!({"type": t, "size": size, "offset": at,
                "fromYear": y.then_some(0), "toYear": y.then_some(9999)});
            filter.iter().for_each(|&(k, v)| q[k] = v.into());
            Ok((
                self.list::<Album>("getAlbumList2", q, ["albumList2", "album"])
                    .await?
                    .1,
                0,
            ))
        };
        if !fill || t == "random" {
            let (list, _) = load(off, n).await?;
            let total = off + list.len() + usize::from(list.len() == n);
            return Ok((list, total));
        }
        Self::collect(off, Some(n), load, |a| &a.id).await
    }

    pub async fn albums(&self, sort: &str, filter: &Q<'_>, off: usize, n: usize) -> Paged<Album> {
        self.album_page(sort, filter, off, n, true).await
    }

    pub async fn album(&self, id: &str) -> Result<(Album, Vec<Song>)> {
        let (album, mut songs) = self.detail("album", id, "song").await?;
        songs.sort_by_key(|s: &Song| (s.disc, s.track));
        Ok((album, songs))
    }

    pub async fn artists(&self, off: usize, n: usize) -> Paged<Artist> {
        if self.server.native {
            let mut q = sorted("name", 2, off, n);
            q["role"] = "albumartist".into();
            return self.nd("artist", q).await;
        }
        let all = self.index("getArtists", "/artists/index").await?;
        let total = all.len();
        Ok((all.into_iter().skip(off).take(n).collect(), total))
    }

    pub async fn artist(&self, id: &str) -> Result<(Artist, Vec<Album>)> {
        let (mut a, albums): (Artist, Vec<Album>) = self.detail("artist", id, "album").await?;
        a.song_count = albums.iter().map(|x| x.song_count).sum();
        Ok((a, albums))
    }

    pub async fn appears(&self, id: &str) -> Result<Vec<Album>> {
        if !self.server.native {
            return Ok(Vec::new());
        }
        let q = json!({"role_artist_id": id, "_sort": "max_year", "_order": "DESC"});
        let (v, _): (Vec<Album>, _) = self.nd("album", q).await?;
        Ok(v.into_iter().filter(|a| !a.by(id)).collect())
    }

    pub async fn top_songs(&self, id: &str) -> Result<Vec<Song>> {
        self.artist_top(id, None).await
    }

    pub(crate) async fn artist_top(&self, id: &str, name: Option<&str>) -> Result<Vec<Song>> {
        if self.server.native {
            let mut q = sorted("frequent", 3, 0, 10);
            q["artists_id"] = id.into();
            return Ok(self.nd("song", q).await?.0);
        }
        let by_id = self.server.ext.iter().any(|e| e == "topSongsByArtistId");
        let q = match (by_id, name.filter(|n| !n.is_empty())) {
            (true, _) => json!({"id": id, "count": 20}),
            (false, Some(name)) => json!({"artist": name, "count": 20}),
            (false, None) => json!({"artist": self.artist(id).await?.0.name, "count": 20}),
        };
        self.get("getTopSongs", q, "/topSongs/song").await
    }

    pub async fn artist_info(&self, id: &str) -> Result<Info> {
        let q = json!({"id": id, "count": 20});
        let mut i: Info = self.get("getArtistInfo2", q, "/artistInfo2").await?;
        i.similar.retain(|a| a.album_count > 0);
        Ok(i)
    }

    pub async fn banner(&self, q: &str) -> Result<String> {
        let base = "https://www.theaudiodb.com/api/v1/json/123";
        let (path, k, v) = match q.strip_prefix("mb:") {
            Some(m) => ("artist-mb", "i", m),
            None => ("search", "s", q),
        };
        let url = reqwest::Url::parse_with_params(&format!("{base}/{path}.php"), [(k, v)])?;
        let err = |e| anyhow!("TheAudioDB: {}", net_err(e));
        let res = self.http.get(url).send().await.map_err(err)?;
        let status = res.status().as_u16();
        ensure!(status < 300, "TheAudioDB returned HTTP {status}.");
        let v: Value = serde_json::from_slice(&res.bytes().await.map_err(err)?)?;
        let low = Some(q.to_lowercase());
        let same = |a: &&Value| a["strArtist"].as_str().map(str::to_lowercase) == low;
        let mut hit = v["artists"].as_array().into_iter().flatten();
        let hit = hit.find(|a| q.starts_with("mb:") || same(a));
        let art = hit.and_then(|a| a["strArtistFanart"].as_str());
        Ok(art.unwrap_or("").into())
    }

    pub async fn playlists(&self) -> Result<Vec<Playlist>> {
        if self.server.native {
            let q = json!({"_sort": "name", "_order": "ASC"});
            return Ok(self.nd("playlist", q).await?.0);
        }
        self.get("getPlaylists", (), "/playlists/playlist").await
    }

    pub async fn playlist(&self, id: &str) -> Result<(Playlist, Vec<Song>)> {
        POOL.scope(Default::default(), self.detail("playlist", id, "entry"))
            .await
    }

    pub async fn songs(&self, sort: &str, off: usize, n: usize) -> Paged<Song> {
        self.collect_songs(sort, off, Some(n)).await
    }

    async fn collect<T, F: Future<Output = Paged<T>>>(
        off: usize,
        limit: Option<usize>,
        load: impl Fn(usize, usize) -> F,
        id: fn(&T) -> &str,
    ) -> Paged<T> {
        let mut rows = Vec::new();
        let mut starts = HashSet::new();
        let mut expected = 0;
        loop {
            let at = off + rows.len();
            let n = limit.map_or(5000, |n| n - rows.len());
            if n == 0 {
                return Ok((rows, at));
            }
            let (mut page, total) = load(at, n).await?;
            if total > 0 {
                expected = total;
            }
            let Some(first) = page.first() else {
                ensure!(
                    limit.is_some() || at >= expected,
                    "The server did not return all the rows."
                );
                return Ok((rows, at));
            };
            let done = total > 0 && at + page.len() >= total;
            let full = limit.is_some() && (total > 0 || page.len() >= n);
            if !rows.is_empty() || !(done || full) {
                ensure!(
                    starts.insert(id(first).to_owned()),
                    "The server repeated a page."
                );
            }
            if limit.is_some() {
                page.truncate(n);
            }
            let end = at + page.len();
            if rows.is_empty() {
                rows = page;
            } else {
                rows.extend(page);
            }
            if done || full {
                return Ok((rows, if total > 0 { total } else { end + 1 }));
            }
        }
    }

    async fn collect_songs(&self, sort: &str, off: usize, limit: Option<usize>) -> Paged<Song> {
        if sort == "starred" && !self.server.native {
            let all = self.starred().await?.2;
            let (total, n) = (all.len(), limit.unwrap_or(usize::MAX));
            return Ok((all.into_iter().skip(off).take(n).collect(), total));
        }
        let load = |at: usize, n: usize| async move {
            if !self.server.native {
                let q = json!({"query": "", "songCount": n, "songOffset": at,
                    "artistCount": 0, "albumCount": 0});
                return Ok((
                    self.list("search3", q, ["searchResult3", "song"]).await?.1,
                    0,
                ));
            }
            let (mut page, mut total) = self.nd::<Song>("song", sorted(sort, 3, at, n)).await?;
            if matches!(sort, "recent" | "frequent")
                && let Some(i) = page.iter().position(|s| s.play_count == 0)
            {
                page.truncate(i);
                total = at + i;
            }
            Ok((page, total))
        };
        Self::collect(off, limit, load, |s| &s.id).await
    }

    pub async fn all_songs(&self, sort: &str) -> Result<Vec<Song>> {
        POOL.scope(Default::default(), async {
            let mut songs = self.collect_songs(sort, 0, None).await?.0;
            songs.shrink_to_fit();
            Ok(songs)
        })
        .await
    }

    pub async fn top(&self) -> Result<(Vec<Artist>, Vec<Song>)> {
        if !self.server.native {
            return Ok(Default::default());
        }
        let q = json!({"_sort": "play_count", "_order": "DESC", "_start": 0, "_end": 10});
        let (a, s) =
            tokio::try_join!(self.nd::<Artist>("artist", q), self.songs("frequent", 0, 4))?;
        Ok((a.0.into_iter().filter(|a| a.play_count > 0).collect(), s.0))
    }

    pub async fn search(&self, query: &str, n: usize) -> Result<Trio> {
        let q = json!({"query": query, "artistCount": n, "albumCount": n, "songCount": n});
        self.trio("search3", q, "searchResult3").await
    }

    pub async fn scanned(&self) -> Result<Option<String>> {
        let v: Value = self.get("getScanStatus", (), "/scanStatus").await?;
        Ok((v["scanning"] != true).then(|| v["lastScan"].as_str().unwrap_or_default().into()))
    }

    pub async fn everything(&self) -> Result<Trio> {
        let albums = self.pages(
            "getAlbumList2",
            ["albumList2", "album"],
            500,
            500,
            |o, n| json!({"type": "alphabeticalByName", "size": n, "offset": o}),
            |a: &Album| &a.id,
        );
        let songs = self.pages(
            "search3",
            ["searchResult3", "song"],
            1250,
            5000,
            |o, n| json!({"query": "", "songCount": n, "songOffset": o, "artistCount": 0, "albumCount": 0}),
            |s: &Song| &s.id,
        );
        let artists = self.index("getArtists", "/artists/index");
        POOL.scope(Default::default(), async {
            tokio::try_join!(artists, albums, songs)
        })
        .await
    }

    pub async fn starred(&self) -> Result<Trio> {
        POOL.scope(
            Default::default(),
            self.trio("getStarred2", ().into(), "starred2"),
        )
        .await
    }

    pub async fn stars(&self) -> Result<Vec<(usize, Box<str>)>> {
        let q = json!({"starred": true, "_sort": "starred_at", "_order": "DESC", "_start": 0, "_end": 1});
        let q = &q;
        let one = |path| async move {
            let (rows, n) = self.nd::<Value>(path, q.clone()).await?;
            let at = rows
                .first()
                .and_then(|r| r["starredAt"].as_str())
                .unwrap_or_default();
            Ok::<_, anyhow::Error>((n, at.into()))
        };
        let (a, b, c) = tokio::try_join!(one("song"), one("album"), one("artist"))?;
        let day = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_secs()
            / 86400;
        Ok(vec![a, b, c, (day as usize, "".into())])
    }

    pub async fn genres(&self) -> Result<Vec<Genre>> {
        self.get("getGenres", (), "/genres/genre").await
    }

    pub async fn extensions(&self) -> Result<Vec<String>> {
        let ptr = "/openSubsonicExtensions";
        let ext: Vec<Value> = self.get("getOpenSubsonicExtensions", (), ptr).await?;
        let names = ext.iter().filter_map(|e| e["name"].as_str());
        Ok(names.map(str::to_string).collect())
    }

    pub async fn lyrics(&self, id: &str) -> Result<Vec<Lyrics>> {
        if !self.server.ext.iter().any(|e| e == "songLyrics") {
            return Ok(Vec::new());
        }
        let ptr = "/lyricsList/structuredLyrics";
        self.get("getLyricsBySongId", json!({"id": id}), ptr).await
    }

    pub async fn radios(&self) -> Result<Vec<Song>> {
        let ptr = "/internetRadioStations/internetRadioStation";
        self.get("getInternetRadioStations", (), ptr).await
    }

    pub async fn song(&self, id: &str) -> Result<Value> {
        self.get("getSong", json!({"id": id}), "/song").await
    }

    pub async fn indexes(&self) -> Result<Vec<Artist>> {
        self.index("getIndexes", "/indexes/index").await
    }

    pub async fn directory(&self, id: &str) -> Result<(String, Vec<Song>)> {
        let (d, children) = self
            .list(
                "getMusicDirectory",
                json!({"id": id}),
                ["directory", "child"],
            )
            .await?;
        Ok((d["name"].as_str().unwrap_or_default().to_owned(), children))
    }

    pub async fn similar_songs(&self, id: &str, n: usize) -> Result<Vec<Song>> {
        let q = json!({"id": id, "count": n});
        self.get("getSimilarSongs2", q, "/similarSongs2/song").await
    }

    pub async fn scrobble(&self, id: &str, on: bool) -> Result<()> {
        let q = json!({"id": id, "submission": on});
        self.act("scrobble", q).await
    }

    pub async fn star(&self, [songs, albums, artists]: &[Vec<Id>; 3], on: bool) -> Result<()> {
        let method = if on { "star" } else { "unstar" };
        let mut url = self.api_url(method, &Value::Null);
        for (key, ids) in [("albumId", albums), ("artistId", artists), ("id", songs)] {
            url.query_pairs_mut()
                .extend_pairs(ids.iter().map(|id| (key, id)));
        }
        self.send(method, url).await.map(drop)
    }

    pub async fn rate(&self, id: &str, n: u8) -> Result<()> {
        self.act("setRating", json!({"id": id, "rating": n})).await
    }

    pub async fn playlist_create(&self, name: &str, ids: &[Id]) -> Result<Playlist> {
        let method = "createPlaylist";
        let mut url = self.api_url(method, &json!({"name": name}));
        url.query_pairs_mut()
            .extend_pairs(ids.iter().map(|id| ("songId", id)));
        parse(take(&mut self.send(method, url).await?, "playlist"))
    }

    pub async fn playlist_update(
        &self,
        id: &str,
        name: Option<&str>,
        comment: Option<&str>,
        public: Option<bool>,
        add: &[Id],
        remove: &[usize],
    ) -> Result<()> {
        let method = "updatePlaylist";
        let q = json!({"playlistId": id, "name": name, "comment": comment, "public": public});
        let mut url = self.api_url(method, &q);
        url.query_pairs_mut()
            .extend_pairs(add.iter().map(|id| ("songIdToAdd", id)))
            .extend_pairs(remove.iter().map(|i| ("songIndexToRemove", i.to_string())));
        self.send(method, url).await.map(drop)
    }

    pub async fn playlist_delete(&self, id: &str) -> Result<()> {
        self.act("deletePlaylist", json!({"id": id})).await
    }

    fn queue_by_index(&self) -> bool {
        self.server.ext.iter().any(|e| e == "indexBasedQueue")
    }

    pub async fn play_queue(&self) -> Result<(Vec<Song>, usize, u64)> {
        let (method, key) = match self.queue_by_index() {
            true => ("getPlayQueueByIndex", "playQueueByIndex"),
            false => ("getPlayQueue", "playQueue"),
        };
        let get = self.list(method, Value::Null, [key, "entry"]);
        let (v, entry): (_, Vec<Song>) = POOL.scope(Default::default(), get).await?;
        let at = v["currentIndex"].as_u64();
        let mut rows = entry.iter().enumerate();
        let index = rows.position(|(n, s)| at.map_or(v["current"] == *s.id, |at| at == n as u64));
        let pos = v["position"].as_u64().unwrap_or_default();
        Ok((entry, index.unwrap_or(0), pos))
    }

    pub async fn save_queue_ids<'a>(
        &self,
        ids: impl Iterator<Item = &'a str> + Clone + Send,
        index: usize,
        pos: u64,
    ) -> Result<()> {
        let (method, key, current) = match self.queue_by_index() {
            true => ("savePlayQueueByIndex", "currentIndex", index.to_string()),
            false => {
                let id = ids.clone().nth(index).unwrap_or_default();
                ("savePlayQueue", "current", id.to_string())
            }
        };
        let mut url = self.api_url(method, &Value::Null);
        url.query_pairs_mut()
            .extend_pairs(ids.map(|id| ("id", id)))
            .append_pair(key, &current)
            .append_pair("position", &pos.to_string());
        self.send(method, url).await.map(drop)
    }
}

fn take(v: &mut Value, k: &str) -> Value {
    v.get_mut(k).map(Value::take).unwrap_or_default()
}

pub fn cache_dir(kind: &str) -> PathBuf {
    crate::config::dir("cache").join("navify").join(kind)
}

pub fn cache_files(dir: &Path) -> Vec<(PathBuf, SystemTime, u64)> {
    let (mut out, mut dirs) = (Vec::new(), vec![dir.to_path_buf()]);
    while let Some(d) = dirs.pop() {
        let entries = std::fs::read_dir(d).into_iter().flatten().flatten();
        for (p, m) in entries.filter_map(|e| Some((e.path(), e.metadata().ok()?))) {
            match m.is_dir() {
                true => dirs.push(p),
                false => out.push((p, m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len())),
            }
        }
    }
    out
}

pub fn prune(dir: &Path, cap: u64) {
    let mut files = cache_files(dir);
    files.sort_by_key(|f| f.1);
    let old = SystemTime::now() - Duration::from_secs(3600);
    let mut total: u64 = files.iter().map(|f| f.2).sum();
    for (p, time, size) in files {
        let tmp = p.extension() == Some("tmp".as_ref());
        if (if tmp { time < old } else { total > cap }) && std::fs::remove_file(&p).is_ok() {
            total -= size;
        }
    }
}

fn cover_id(id: &str) -> &str {
    if let Some(i) = id.find("https://") {
        return &id[i..];
    }
    let wide = id.strip_prefix('b').and_then(|r| r.split_once(':'));
    let wide = wide.filter(|(n, _)| n.parse::<f32>().is_ok());
    let id = wide.map_or(id, |w| w.1);
    ["w:", "o:"]
        .iter()
        .fold(id, |id, p| id.strip_prefix(p).unwrap_or(id))
}
