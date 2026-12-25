use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result};
use serde::{Deserialize, Deserializer, Serialize};

use crate::api::Server;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub servers: Vec<Server>,
    pub active: Option<String>,
    #[serde(deserialize_with = "saved_settings")]
    pub settings: Settings,
}

fn saved_settings<'de, D: Deserializer<'de>>(data: D) -> Result<Settings, D::Error> {
    let mut s = renamed_keys(data)?;
    let keys = s.keys.values_mut();
    keys.filter(|c| crate::app::fixed(c))
        .for_each(String::clear);
    s.check().map(|()| s).map_err(serde::de::Error::custom)
}

pub(crate) fn renamed_keys<'de, D: Deserializer<'de>>(data: D) -> Result<Settings, D::Error> {
    let mut s = Settings::deserialize(data)?;
    if let Some(combo) = s.keys.remove("lib_find") {
        s.keys.entry("library_search".into()).or_insert(combo);
    }
    Ok(s)
}

type Range = std::ops::RangeInclusive<f32>;

macro_rules! settings {
    ($($field:ident: $ty:ty = $value:expr $(=> $allowed:expr $(=> $name:ident: $cty:ty)?)?),+ $(,)?) => {
        #[derive(Clone, Debug, Serialize, Deserialize)]
        #[serde(default)]
        pub struct Settings { $(pub $field: $ty,)+ }

        impl Default for Settings {
            fn default() -> Self { Self { $($field: $value,)+ } }
        }

        impl Settings {
            pub(crate) const REPLAYGAIN: [(&str, &str); 3] =
                [("off", "Off"), ("track", "Track"), ("album", "Album")];
            pub(crate) const FORMATS: [(&str, &str); 4] =
                [("", "Original"), ("mp3", "MP3"), ("opus", "Opus"), ("aac", "AAC")];
            pub(crate) const PLAY_MODES: [(u8, &str); 4] =
                [(0, "Play now"), (3, "Add next"), (2, "Add to the end"), (1, "Shuffle")];
            pub(crate) const ALIGNS: [(u8, &str); 3] = [(0, "Left"), (1, "Center"), (2, "Right")];
            pub(crate) const VOLUME: f32 = 0.8;
            $($($(pub(crate) const $name: $cty = $allowed;)?)?)+

            pub fn check(&self) -> Result<(), &'static str> {
                let ok = Self::REPLAYGAIN.iter().any(|&(k, _)| k == self.replaygain.as_str())
                    && Self::FORMATS.iter().any(|&(k, _)| k == self.transcode_format.as_str())
                    && Self::PLAY_MODES.iter().any(|&(k, _)| k == self.play_mode)
                    && Self::ALIGNS.iter().any(|&(k, _)| k == self.lyrics_align)
                    && (280.0..=480.0).contains(&self.panels.0)
                    && (280.0..=420.0).contains(&self.panels.1)
                    $($(&& ($allowed).contains(&self.$field))?)+;
                ok.then_some(()).ok_or("A value in the settings is out of range.")
            }
        }
    };
}

settings! {
    replaygain: String = "track".into(),
    preamp_db: f32 = 0.0 => -15.0..=15.0 => GAIN: Range,
    crossfade_secs: f32 = 0.0 => 0.0..=12.0 => CROSSFADE: Range,
    volume: f32 = Self::VOLUME => 0.0..=1.0,
    transcode_format: String = String::new(),
    transcode_max_bitrate: u32 = 0 => [0, 320, 256, 192, 128, 96] => BITRATES: [u32; 6],
    queue_sync: bool = true,
    scrobble: bool = true,
    fallback_db: f32 = 0.0 => Self::GAIN,
    device: String = String::new(),
    device_name: String = String::new(),
    zoom: f32 = 1.0 => [0.8, 0.9, 1.0, 1.1, 1.25, 1.5] => ZOOMS: [f32; 6],
    window: (f32, f32) = (1280.0, 800.0),
    maximized: bool = false,
    remaining: bool = false,
    disc_grid: bool = false,
    tray: bool = false,
    panels: (f32, f32) = (300.0, 320.0),
    lib_collapsed: bool = false,
    banners: bool = true,
    lib_sort: u8 = 0 => 0..=2,
    scrobble_pct: f32 = 50.0 => 10.0..=100.0 => SCROBBLE_PCT: Range,
    seek_secs: f32 = 5.0 => 1.0..=30.0 => SEEK: Range,
    rg_clip: bool = true,
    lyrics_offset: f32 = 0.0 => -5.0..=5.0 => LYRICS_OFFSET: Range,
    lyrics_size: f32 = 32.0 => 20.0..=48.0 => LYRICS_SIZE: Range,
    compact: bool = false,
    scrobble_by_time: bool = false,
    scrobble_secs: f32 = 240.0 => 10.0..=600.0 => SCROBBLE_SECS: Range,
    lyrics_follow: bool = true,
    lyrics_search: bool = false,
    play_mode: u8 = 0,
    ratings: bool = false,
    plays: bool = false,
    start_min: bool = false,
    min_tray: bool = false,
    queue_skip: String = String::new(),
    confirm_queue: bool = false,
    keys: std::collections::BTreeMap<String, String> = Default::default(),
    notify: bool = false,
    awake: bool = false,
    vol_step: f32 = 10.0 => 1.0..=25.0 => VOL_STEP: Range,
    lyrics_align: u8 = 0,
    smooth: bool = true,
    hide_album: bool = false,
    hide_added: bool = false,
    hide_plays: bool = false,
    hide_duration: bool = false,
    lib_view: u8 = 1 => 0..=3,
    pins: Vec<String> = Vec::new(),
    shuffle: bool = false,
    repeat: u8 = 0 => 0..=2,
}

pub fn dir(kind: &str) -> PathBuf {
    let env = |n| Some(PathBuf::from(std::env::var_os(n)?)).filter(|p| p.is_absolute());
    let home = || std::env::home_dir().expect("The system has no home directory.");
    let support = "Library/Application Support";
    let (app_data, library, xdg, folder) = match kind {
        "cache" => ("LOCALAPPDATA", "Library/Caches", "XDG_CACHE_HOME", ".cache"),
        "config" => ("APPDATA", support, "XDG_CONFIG_HOME", ".config"),
        _ => ("APPDATA", support, "XDG_DATA_HOME", ".local/share"),
    };
    if cfg!(test) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/tmp");
        static CLEAN: std::sync::Once = std::sync::Once::new();
        CLEAN.call_once(|| {
            let age = |e: &std::fs::DirEntry| {
                e.metadata().and_then(|m| m.modified()).ok()?.elapsed().ok()
            };
            let runs = std::fs::read_dir(&root).into_iter().flatten().flatten();
            let old = runs.filter(|e| age(e).is_some_and(|age| age.as_secs() > 3600));
            old.for_each(|e| drop(std::fs::remove_dir_all(e.path())));
        });
        root.join(format!("navify-test-{}", std::process::id()))
    } else if cfg!(windows) {
        env(app_data).expect("The system has no application data directory.")
    } else if cfg!(target_os = "macos") {
        home().join(library)
    } else {
        env(xdg).unwrap_or_else(|| home().join(folder))
    }
}

fn path() -> PathBuf {
    dir("config").join("navify/config.json")
}

pub(crate) fn write(path: &Path, bytes: &[u8], private: bool) -> std::io::Result<()> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = path.parent().expect("a file directory");
    std::fs::create_dir_all(dir)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    }
    let (tmp, mut file) = loop {
        let count = NEXT.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!("navify-{}-{count}.tmp", std::process::id()));
        match options.open(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let result = file.write_all(bytes);
    let result = result.and_then(|()| if private { file.sync_all() } else { Ok(()) });
    drop(file);
    let result = result.and_then(|()| std::fs::rename(&tmp, path));
    result.inspect_err(|_| drop(std::fs::remove_file(&tmp)))
}

impl Config {
    pub fn load() -> Self {
        let path = path();
        let dir = path.parent().expect("a config folder");
        crate::api::prune(crate::api::cache_files(dir), u64::MAX);
        let config = match std::fs::read_to_string(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Self::default(),
            text => text.and_then(|text| Ok(serde_json::from_str(&text)?)),
        };
        let path = path.display();
        config.unwrap_or_else(|e| panic!("Cannot read the configuration file {path}: {e}"))
    }

    pub fn save(&self) -> Result<()> {
        let (path, bytes) = (path(), serde_json::to_vec_pretty(self)?);
        if std::fs::read(&path).ok().as_deref() == Some(bytes.as_slice()) {
            return Ok(());
        }
        Ok(write(&path, &bytes, true)?)
    }
}

fn entry(server_id: &str) -> Result<keyring_core::Entry> {
    #[cfg(target_os = "macos")]
    let store = apple_native_keyring_store::keychain::Store::new();
    #[cfg(target_os = "windows")]
    let store = windows_native_keyring_store::Store::new();
    #[cfg(all(unix, not(target_os = "macos")))]
    let store = dbus_secret_service_keyring_store::Store::new();
    keyring_core::set_default_store(store.context("The credential store is not available.")?);
    keyring_core::Entry::new("navify", server_id).context("Could not access the credential store.")
}

pub fn remember(server_id: &str, password: &str) -> Result<()> {
    let set = entry(server_id)?.set_password(password);
    set.context("Could not store the password.")
}

pub fn recall(server_id: &str) -> Result<Option<String>> {
    match entry(server_id)?.get_password() {
        Err(keyring_core::Error::NoEntry) => Ok(None),
        password => password.map(Some).context("Could not read the password."),
    }
}

pub fn forget(server_id: &str) -> Result<()> {
    match entry(server_id).map(|entry| entry.delete_credential()) {
        Err(_) | Ok(Err(keyring_core::Error::NoEntry)) => Ok(()),
        Ok(result) => result.context("Could not delete the password."),
    }
}

#[test]
fn a_start_removes_old_temporary_config_files() {
    use std::time::{Duration, SystemTime};
    let dir = path().parent().expect("a folder").to_path_buf();
    std::fs::create_dir_all(&dir).expect("a folder");
    let (old, new) = (dir.join("navify-1-1.tmp"), dir.join("navify-1-2.tmp"));
    let hours_ago = SystemTime::now() - Duration::from_secs(7200);
    for (file, age) in [(&old, hours_ago), (&new, SystemTime::now())] {
        let file = std::fs::File::create(file).expect("a file");
        file.set_modified(age).expect("a time");
    }
    Config::load();
    assert!(!old.exists() && new.exists());
    std::fs::remove_file(new).expect("removed");
}
