use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::pool::{pooled, round_cover, shared_list, text};

pub type Id = Arc<str>;

pub type Trio = (Vec<Artist>, Vec<Album>, Vec<Song>);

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
    #[serde(
        deserialize_with = "round_cover",
        skip_serializing_if = "str::is_empty"
    )]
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

impl Artist {
    pub fn banner_key(&self) -> String {
        match self.music_brainz_id.as_str() {
            "" => format!("banner:{}", self.name),
            id => format!("banner:mb:{id}"),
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
    #[serde(alias = "albumArtist")]
    #[serde(deserialize_with = "pooled", skip_serializing_if = "str::is_empty")]
    pub artist: Arc<str>,
    #[serde(alias = "albumArtistId")]
    #[serde(deserialize_with = "pooled", skip_serializing_if = "str::is_empty")]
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
    #[serde(deserialize_with = "pooled", skip_serializing_if = "str::is_empty")]
    pub release_date: Arc<str>,
    #[serde(alias = "createdAt")]
    #[serde(deserialize_with = "pooled", skip_serializing_if = "str::is_empty")]
    pub created: Arc<str>,
    #[serde(deserialize_with = "pooled", skip_serializing_if = "str::is_empty")]
    pub genre: Arc<str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub genres: Vec<Genre>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(
        deserialize_with = "shared_list",
        skip_serializing_if = "<[_]>::is_empty"
    )]
    pub artists: Arc<[Artist]>,
    #[serde(
        deserialize_with = "shared_list",
        skip_serializing_if = "<[_]>::is_empty"
    )]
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
    #[serde(
        deserialize_with = "shared_list",
        skip_serializing_if = "<[_]>::is_empty"
    )]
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
