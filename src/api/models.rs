use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::pool::{empty_artists, empty_str, pooled, shared_list};

pub type Id = Arc<str>;

pub type Trio = (Vec<Artist>, Vec<Album>, Vec<Song>);

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(from = "RgWire", into = "RgWire")]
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

impl Rg {
    pub fn new(v: [Option<f32>; 4]) -> Self {
        Self(v.map(|v| v.filter(|x| x.is_finite()).unwrap_or(f32::NAN)))
    }
    pub fn track_gain(self) -> Option<f32> {
        self.0[0].is_finite().then_some(self.0[0])
    }
    pub fn album_gain(self) -> Option<f32> {
        self.0[1].is_finite().then_some(self.0[1])
    }
    pub fn track_peak(self) -> Option<f32> {
        self.0[2].is_finite().then_some(self.0[2])
    }
    pub fn album_peak(self) -> Option<f32> {
        self.0[3].is_finite().then_some(self.0[3])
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

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RgWire {
    #[serde(alias = "rgTrackGain", skip_serializing_if = "Option::is_none")]
    track_gain: Option<f32>,
    #[serde(alias = "rgAlbumGain", skip_serializing_if = "Option::is_none")]
    album_gain: Option<f32>,
    #[serde(alias = "rgTrackPeak", skip_serializing_if = "Option::is_none")]
    track_peak: Option<f32>,
    #[serde(alias = "rgAlbumPeak", skip_serializing_if = "Option::is_none")]
    album_peak: Option<f32>,
}

impl From<Rg> for RgWire {
    fn from(r: Rg) -> Self {
        let [track_gain, album_gain, track_peak, album_peak] = r.get();
        Self {
            track_gain,
            album_gain,
            track_peak,
            album_peak,
        }
    }
}

impl From<RgWire> for Rg {
    fn from(r: RgWire) -> Self {
        Self::new([r.track_gain, r.album_gain, r.track_peak, r.album_peak])
    }
}

trait Zero {
    fn zero() -> Self;
    fn is_zero(&self) -> bool;
}

impl Zero for Arc<str> {
    fn zero() -> Self {
        empty_str()
    }
    fn is_zero(&self) -> bool {
        self.is_empty()
    }
}

impl Zero for Arc<[Artist]> {
    fn zero() -> Self {
        empty_artists()
    }
    fn is_zero(&self) -> bool {
        self.is_empty()
    }
}

impl<T> Zero for Vec<T> {
    fn zero() -> Self {
        Vec::new()
    }
    fn is_zero(&self) -> bool {
        self.is_empty()
    }
}

macro_rules! std_zero {
    ($($t:ty),+) => {
        $(impl Zero for $t {
            fn zero() -> Self { Self::default() }
            fn is_zero(&self) -> bool { *self == Self::default() }
        })+
    };
}
std_zero!(u8, u32, i64, f32, bool, Box<str>, String, Value, Rg);

macro_rules! models {
    ($($(#[$meta:meta])* pub struct $name:ident $(($de:ident))? {
        $(pub $field:ident: $kind:ty $([$attr:meta])? $(=> $read:literal)?,)*
    })*) => {
        $(#[derive(Clone, Debug, Serialize)]
        $(#[derive($de)] #[serde(default)])?
        $(#[$meta])*
        #[serde(rename_all = "camelCase")]
        pub struct $name {
            $($(#[serde($attr)])? $(#[serde(deserialize_with = $read)])?
            #[serde(skip_serializing_if = "Zero::is_zero")]
            pub $field: $kind,)*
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
    pub struct Genre(Deserialize) {
        pub name: String [alias = "value"],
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

    pub struct Album(Deserialize) {
        pub id: Id => "pooled",
        pub name: Arc<str> => "pooled",
        pub artist: Arc<str> [alias = "albumArtist"] => "pooled",
        pub artist_id: Id [alias = "albumArtistId"] => "pooled",
        pub year: u32 [alias = "maxYear"],
        pub song_count: u32,
        pub duration: f32,
        pub play_count: u32,
        pub starred: bool,
        pub cover: Arc<str> => "pooled",
        pub compilation: bool [alias = "isCompilation"],
        pub release_types: Vec<String>,
        pub release_date: Arc<str> => "pooled",
        pub created: Arc<str> [alias = "createdAt"] => "pooled",
        pub genre: Arc<str> => "pooled",
        pub genres: Vec<Genre>,
        pub labels: Vec<String>,
        pub artists: Arc<[Artist]> => "shared_list",
        pub album_artists: Arc<[Artist]> => "shared_list",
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
    pub struct Playlist(Deserialize) {
        pub id: Id,
        pub name: String,
        pub comment: String,
        pub owner: String [alias = "ownerName"],
        pub public: bool,
        pub song_count: u32,
        pub duration: f32,
        pub cover: Arc<str>,
        pub changed: String [alias = "updatedAt"],
        pub rules: Value,
    }

    pub struct Info(Deserialize) {
        pub biography: String,
        pub similar: Vec<Artist> [rename = "similarArtist"],
    }

    pub struct Lyrics(Deserialize) {
        pub synced: bool,
        pub offset: i64,
        pub lines: Vec<(Option<u64>, String)> [rename = "line"],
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
        let a = &self.album_artists;
        let artists = if a.is_empty() { &self.artists } else { a };
        *self.artist_id == *id || artists.iter().any(|a| *a.id == *id)
    }

    pub(crate) fn genre_names(&self) -> impl Iterator<Item = &str> {
        self.genres.iter().map(|g| &*g.name).chain([&*self.genre])
    }
}
