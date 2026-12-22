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
        $(pub $field:ident: $kind:ty $([$attr:meta])? $(=> $read:literal)?,)*
    })*) => {
        $(#[derive(Clone, Debug, Default, Serialize, Deserialize)]
        $(#[$meta])*
        #[serde(default, rename_all = "camelCase")]
        pub struct $name {
            $($(#[serde($attr)])? $(#[serde(deserialize_with = $read)])?
            #[serde(skip_serializing_if = "is_default")]
            pub $field: $kind,)*
        })*
    };
}

models! {
    #[derive(Copy, PartialEq)]
    pub struct Rg {
        pub track_gain: Option<f32> [alias = "rgTrackGain"],
        pub album_gain: Option<f32> [alias = "rgAlbumGain"],
        pub track_peak: Option<f32> [alias = "rgTrackPeak"],
        pub album_peak: Option<f32> [alias = "rgAlbumPeak"],
    }

    #[derive(PartialEq)]
    pub struct Genre {
        pub name: String [alias = "value"],
    }

    #[derive(PartialEq, Eq, Hash)]
    pub struct Artist {
        pub id: Id => "pooled",
        pub name: Arc<str> => "pooled",
        pub cover: Arc<str> => "round_cover",
        pub album_count: u32,
        pub song_count: u32,
        pub play_count: u32,
        pub starred: bool,
        pub music_brainz_id: String [alias = "mbzArtistId"],
    }

    pub struct Album {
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
        pub id: Id => "text",
        pub title: Box<str> => "text",
        pub track: u32 [alias = "trackNumber"],
        pub disc: u32 [rename = "discNumber"],
        pub duration: f32,
        pub album: Arc<str> => "pooled",
        pub album_id: Arc<str> => "pooled",
        pub artist: Arc<str> => "pooled",
        pub artist_id: Id => "pooled",
        pub genre: Arc<str> => "pooled",
        pub year: u32,
        pub sampling_rate: u32 [alias = "sampleRate"],
        pub bit_rate: u32,
        pub suffix: Arc<str> => "pooled",
        pub play_count: u32,
        pub user_rating: u8 [alias = "rating"],
        pub starred: bool,
        pub starred_at: Box<str>,
        pub created: Box<str> [alias = "createdAt"],
        pub cover: Arc<str> => "pooled",
        pub is_dir: bool,
        pub explicit: bool,
        pub artists: Arc<[Artist]> => "shared_list",
        pub url: Box<str> [alias = "streamUrl"],
        pub rg: Rg [flatten],
    }

    #[derive(PartialEq)]
    pub struct Playlist {
        pub id: Id => "text",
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

    pub struct Info {
        pub biography: String,
        pub similar: Vec<Artist> [rename = "similarArtist"],
    }

    pub struct Lyrics {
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
