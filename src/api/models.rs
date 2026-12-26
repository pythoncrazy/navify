use std::sync::Arc;

use serde::{Deserialize, Serialize, Serializer, ser::SerializeMap};
use serde_json::Value;

use super::pool::{empty_artists, empty_str};

pub type Id = Arc<str>;

pub type Trio = (Vec<Artist>, Vec<Album>, Vec<Song>);

pub(super) const RG_KEYS: [&str; 4] = ["trackGain", "albumGain", "trackPeak", "albumPeak"];

#[derive(Clone, Copy, Debug)]
pub struct Rg([f32; 4]);

impl Default for Rg {
    fn default() -> Self {
        Self([f32::NAN; 4])
    }
}

impl PartialEq for Rg {
    fn eq(&self, other: &Self) -> bool {
        self.get() == other.get()
    }
}

impl Serialize for Rg {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(None)?;
        for (key, val) in RG_KEYS.into_iter().zip(self.get()) {
            if let Some(val) = val {
                map.serialize_entry(key, &val)?;
            }
        }
        map.end()
    }
}

impl Rg {
    pub fn new(v: [Option<f32>; 4]) -> Self {
        Self(v.map(|v| v.filter(|x| x.is_finite()).unwrap_or(f32::NAN)))
    }
    pub fn track_gain(self) -> Option<f32> {
        self.get()[0]
    }
    pub fn album_gain(self) -> Option<f32> {
        self.get()[1]
    }
    pub fn track_peak(self) -> Option<f32> {
        self.get()[2]
    }
    pub fn album_peak(self) -> Option<f32> {
        self.get()[3]
    }
    pub(crate) fn get(self) -> [Option<f32>; 4] {
        self.0.map(|v| v.is_finite().then_some(v))
    }
    pub(crate) fn set(&mut self, i: usize, v: Option<f32>) {
        if let Some(v) = v.filter(|x| x.is_finite()) {
            self.0[i] = v;
        }
    }
    pub(crate) fn or(self, other: Self) -> Self {
        Self(std::array::from_fn(|i| {
            crate::theme::either(self.0[i].is_finite(), self.0[i], other.0[i])
        }))
    }
}

trait Zero {
    fn zero() -> Self;
    fn is_zero(&self) -> bool;
}

macro_rules! zero {
    ($($t:ty $([$g:ident])? => $z:expr, $e:expr;)+) => {
        $(impl$(<$g>)? Zero for $t {
            fn zero() -> Self { $z }
            fn is_zero(&self) -> bool { ($e)(self) }
        })+
    };
    ($($t:ty),+) => {
        $(impl Zero for $t {
            fn zero() -> Self { Self::default() }
            fn is_zero(&self) -> bool { *self == Self::default() }
        })+
    };
}

zero! {
    Arc<str> => empty_str(), |s: &Self| s.is_empty();
    Arc<[Artist]> => empty_artists(), |s: &Self| s.is_empty();
    Vec<T> [T] => Vec::new(), Vec::is_empty;
}
zero!(u8, u32, i64, f32, bool, Box<str>, String, Value, Rg);

macro_rules! models {
    ($($(#[$meta:meta])* $vis:vis struct $name:ident $(($de:ident))? {
        $($fvis:vis $field:ident: $kind:ty $([$attr:meta])? $(=> $read:literal)?,)*
    })*) => {
        $(#[derive(Clone, Debug, Serialize)]
        $(#[derive($de)] #[serde(default)])?
        $(#[$meta])*
        #[serde(rename_all = "camelCase")]
        $vis struct $name {
            $($(#[serde($attr)])? $(#[serde(deserialize_with = $read)])?
            #[serde(skip_serializing_if = "Zero::is_zero")]
            $fvis $field: $kind,)*
        }
        impl Default for $name {
            fn default() -> Self {
                Self { $($field: Zero::zero(),)* }
            }
        })*
    };
}

models! {
    #[derive(PartialEq)]
    pub struct Genre {
        pub name: String,
    }

    #[derive(PartialEq, Eq, Hash)]
    pub struct Artist {
        pub id: Id,
        pub name: Arc<str>,
        pub cover: Arc<str>,
        pub album_count: u32,
        pub song_count: u32,
        pub play_count: u32,
        pub starred: bool,
        pub music_brainz_id: String,
    }

    pub struct Album {
        pub id: Id,
        pub name: Arc<str>,
        pub artist: Arc<str>,
        pub artist_id: Id,
        pub year: u32,
        pub song_count: u32,
        pub duration: f32,
        pub play_count: u32,
        pub starred: bool,
        pub cover: Arc<str>,
        pub compilation: bool,
        pub release_types: Vec<String>,
        pub release_date: Arc<str>,
        pub created: Arc<str>,
        pub genre: Arc<str>,
        pub genres: Vec<Genre>,
        pub labels: Vec<String>,
        pub artists: Arc<[Artist]>,
        pub album_artists: Arc<[Artist]>,
    }

    pub struct Song {
        pub id: Id,
        pub title: Box<str>,
        pub track: u32,
        pub disc: u32 [rename = "discNumber"],
        pub duration: f32,
        pub album: Arc<str>,
        pub album_id: Arc<str>,
        pub artist: Arc<str>,
        pub artist_id: Id,
        pub genre: Arc<str>,
        pub year: u32,
        pub sampling_rate: u32,
        pub bit_rate: u32,
        pub suffix: Arc<str>,
        pub play_count: u32,
        pub user_rating: u8,
        pub starred: bool,
        pub starred_at: Arc<str>,
        pub created: Arc<str>,
        pub cover: Arc<str>,
        pub is_dir: bool,
        pub explicit: bool,
        pub artists: Arc<[Artist]>,
        pub url: Box<str>,
        pub rg: Rg [flatten],
    }

    #[derive(PartialEq)]
    pub struct Playlist {
        pub id: Id,
        pub name: String,
        pub comment: String,
        pub owner: String,
        pub public: bool,
        pub song_count: u32,
        pub duration: f32,
        pub cover: Arc<str>,
        pub changed: String,
        pub rules: Value,
    }

    pub struct Info(Deserialize) {
        pub biography: String => "crate::api::json::clean_str",
        pub similar: Vec<Artist> [rename = "similarArtist"] => "crate::api::json::or_default",
    }

    pub struct Lyrics(Deserialize) {
        pub synced: bool => "crate::api::json::or_default",
        pub offset: i64 => "crate::api::json::or_default",
        pub lines: Vec<(Option<u64>, String)> [rename = "line"] => "crate::api::json::lyrics_lines",
    }
}

impl Artist {
    pub fn banner_key(&self) -> String {
        match self.music_brainz_id.as_str() {
            "" => format!("banner:{}", self.name),
            id => format!("banner:mb:{id}"),
        }
    }
}

impl Album {
    pub(crate) fn by(&self, id: &str) -> bool {
        let artists = if self.album_artists.is_empty() {
            &self.artists
        } else {
            &self.album_artists
        };
        *self.artist_id == *id || artists.iter().any(|a| *a.id == *id)
    }

    pub(crate) fn genre_names(&self) -> impl Iterator<Item = &str> {
        self.genres.iter().map(|g| &*g.name).chain([&*self.genre])
    }
}
