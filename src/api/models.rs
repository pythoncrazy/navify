use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::pool::{pooled, round_cover, shared_list, text};

pub type Id = Arc<str>;

pub type Trio = (Vec<Artist>, Vec<Album>, Vec<Song>);

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

macro_rules! models {
    ($($(#[$meta:meta])* pub struct $name:ident {
        $($(#[$field_meta:meta])* pub $field:ident: $kind:ty,)*
    })*) => {
        $(#[derive(Clone, Debug, Default, Serialize, Deserialize)]
        $(#[$meta])*
        #[serde(default, rename_all = "camelCase")]
        pub struct $name {
            $($(#[$field_meta])* #[serde(skip_serializing_if = "is_default")] pub $field: $kind,)*
        })*
    };
}

models! {
    #[derive(Copy, PartialEq)]
    pub struct Rg {
        #[serde(alias = "rgTrackGain")]
        pub track_gain: Option<f32>,
        #[serde(alias = "rgAlbumGain")]
        pub album_gain: Option<f32>,
        #[serde(alias = "rgTrackPeak")]
        pub track_peak: Option<f32>,
        #[serde(alias = "rgAlbumPeak")]
        pub album_peak: Option<f32>,
    }

    #[derive(PartialEq)]
    pub struct Genre {
        #[serde(alias = "value")]
        pub name: String,
    }

    #[derive(PartialEq, Eq, Hash)]
    pub struct Artist {
        #[serde(deserialize_with = "pooled")]
        pub id: Id,
        #[serde(deserialize_with = "pooled")]
        pub name: Arc<str>,
        #[serde(deserialize_with = "round_cover")]
        pub cover: Arc<str>,
        pub album_count: u32,
        pub song_count: u32,
        pub play_count: u32,
        pub starred: bool,
        #[serde(alias = "mbzArtistId")]
        pub music_brainz_id: String,
    }

    pub struct Album {
        #[serde(deserialize_with = "pooled")]
        pub id: Id,
        #[serde(deserialize_with = "pooled")]
        pub name: Arc<str>,
        #[serde(alias = "albumArtist", deserialize_with = "pooled")]
        pub artist: Arc<str>,
        #[serde(alias = "albumArtistId", deserialize_with = "pooled")]
        pub artist_id: Id,
        #[serde(alias = "maxYear")]
        pub year: u32,
        pub song_count: u32,
        pub duration: f32,
        pub play_count: u32,
        pub starred: bool,
        #[serde(deserialize_with = "pooled")]
        pub cover: Arc<str>,
        #[serde(alias = "isCompilation")]
        pub compilation: bool,
        pub release_types: Vec<String>,
        #[serde(deserialize_with = "pooled")]
        pub release_date: Arc<str>,
        #[serde(alias = "createdAt", deserialize_with = "pooled")]
        pub created: Arc<str>,
        #[serde(deserialize_with = "pooled")]
        pub genre: Arc<str>,
        pub genres: Vec<Genre>,
        pub labels: Vec<String>,
        #[serde(deserialize_with = "shared_list")]
        pub artists: Arc<[Artist]>,
        #[serde(deserialize_with = "shared_list")]
        pub album_artists: Arc<[Artist]>,
    }

    pub struct Song {
        #[serde(deserialize_with = "text")]
        pub id: Id,
        #[serde(deserialize_with = "text")]
        pub title: Box<str>,
        #[serde(alias = "trackNumber")]
        pub track: u32,
        #[serde(rename = "discNumber")]
        pub disc: u32,
        pub duration: f32,
        #[serde(deserialize_with = "pooled")]
        pub album: Arc<str>,
        #[serde(deserialize_with = "pooled")]
        pub album_id: Arc<str>,
        #[serde(deserialize_with = "pooled")]
        pub artist: Arc<str>,
        #[serde(deserialize_with = "pooled")]
        pub artist_id: Id,
        #[serde(deserialize_with = "pooled")]
        pub genre: Arc<str>,
        pub year: u32,
        #[serde(alias = "sampleRate")]
        pub sampling_rate: u32,
        pub bit_rate: u32,
        #[serde(deserialize_with = "pooled")]
        pub suffix: Arc<str>,
        pub play_count: u32,
        #[serde(alias = "rating")]
        pub user_rating: u8,
        pub starred: bool,
        pub starred_at: Box<str>,
        #[serde(alias = "createdAt")]
        pub created: Box<str>,
        #[serde(deserialize_with = "pooled")]
        pub cover: Arc<str>,
        pub is_dir: bool,
        pub explicit: bool,
        #[serde(deserialize_with = "shared_list")]
        pub artists: Arc<[Artist]>,
        #[serde(alias = "streamUrl")]
        pub url: Box<str>,
        #[serde(flatten)]
        pub rg: Rg,
    }

    #[derive(PartialEq)]
    pub struct Playlist {
        #[serde(deserialize_with = "text")]
        pub id: Id,
        pub name: String,
        pub comment: String,
        #[serde(alias = "ownerName")]
        pub owner: String,
        pub public: bool,
        pub song_count: u32,
        pub duration: f32,
        pub cover: Arc<str>,
        #[serde(alias = "updatedAt")]
        pub changed: String,
        pub rules: Value,
    }

    pub struct Info {
        pub biography: String,
        #[serde(rename = "similarArtist")]
        pub similar: Vec<Artist>,
    }

    pub struct Lyrics {
        pub synced: bool,
        pub offset: i64,
        #[serde(rename = "line")]
        pub lines: Vec<(Option<u64>, String)>,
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
        let artists = match self.album_artists.is_empty() {
            true => &self.artists,
            false => &self.album_artists,
        };
        self.artist_id.as_ref() == id || artists.iter().any(|a| *a.id == *id)
    }

    pub(crate) fn genre_names(&self) -> impl Iterator<Item = &str> {
        self.genres.iter().map(|g| &*g.name).chain([&*self.genre])
    }
}
