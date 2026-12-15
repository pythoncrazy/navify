use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::api::Server;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub servers: Vec<Server>,
    pub active: Option<String>,
    pub settings: Settings,
}

macro_rules! settings {
    ($($field:ident: $ty:ty = $value:expr),+ $(,)?) => {
        #[derive(Clone, Debug, Serialize, Deserialize)]
        #[serde(default)]
        pub struct Settings { $(pub $field: $ty,)+ }

        impl Default for Settings {
            fn default() -> Self {
                Self { $($field: $value,)+ }
            }
        }
    };
}

settings! {
    replaygain: String = "track".into(),
    preamp_db: f32 = 0.0,
    crossfade_secs: f32 = 0.0,
    volume: f32 = 0.8,
    transcode_format: String = String::new(),
    transcode_max_bitrate: u32 = 0,
    queue_sync: bool = true,
    scrobble: bool = true,
    fallback_db: f32 = 0.0,
    device: String = String::new(),
    zoom: f32 = 1.0,
    window: (f32, f32) = (1280.0, 800.0),
    remaining: bool = false,
    disc_grid: bool = false,
    tray: bool = false,
    panels: (f32, f32) = (300.0, 320.0),
    lib_collapsed: bool = false,
    banners: bool = true,
    lib_sort: u8 = 0,
    scrobble_pct: f32 = 50.0,
    seek_secs: f32 = 5.0,
    rg_clip: bool = true,
    lyrics_offset: f32 = 0.0,
    lyrics_size: f32 = 32.0,
    compact: bool = false,
    scrobble_by_time: bool = false,
    scrobble_secs: f32 = 240.0,
    lyrics_follow: bool = true,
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
    vol_step: f32 = 10.0,
    lyrics_align: u8 = 0,
    smooth: bool = true,
    hide_album: bool = false,
    hide_added: bool = false,
    hide_plays: bool = false,
    hide_duration: bool = false,
    lib_view: u8 = 1,
    pins: Vec<String> = Vec::new(),
}

impl Settings {
    pub(crate) const ZOOMS: [f32; 6] = [0.8, 0.9, 1.0, 1.1, 1.25, 1.5];

    pub fn check(&self) -> Result<(), &'static str> {
        let within = |v: f32, lo: f32, hi: f32| (lo..=hi).contains(&v);
        let ok = Self::ZOOMS.contains(&self.zoom)
            && ["off", "track", "album"].contains(&self.replaygain.as_str())
            && self.lib_sort < 3
            && self.lib_view < 4
            && self.play_mode < 4
            && self.lyrics_align < 3
            && within(self.volume, 0.0, 1.0)
            && within(self.crossfade_secs, 0.0, 12.0)
            && within(self.preamp_db, -15.0, 15.0)
            && within(self.fallback_db, -15.0, 15.0)
            && within(self.seek_secs, 1.0, 30.0)
            && within(self.vol_step, 1.0, 25.0)
            && within(self.lyrics_offset, -5.0, 5.0)
            && within(self.lyrics_size, 20.0, 48.0)
            && within(self.scrobble_pct, 10.0, 100.0)
            && within(self.scrobble_secs, 10.0, 600.0)
            && within(self.panels.0, 280.0, 480.0)
            && within(self.panels.1, 280.0, 420.0);
        ok.then_some(())
            .ok_or("A value in the settings is out of range.")
    }
}

pub fn dir(kind: &str) -> PathBuf {
    let env = |k: &str| {
        std::env::var_os(k)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let home = || std::env::home_dir().expect("The system has no home directory.");
    let (xdg, unix, mac, win) = match kind {
        "config" => (
            "XDG_CONFIG_HOME",
            ".config",
            "Library/Application Support",
            "APPDATA",
        ),
        "cache" => ("XDG_CACHE_HOME", ".cache", "Library/Caches", "LOCALAPPDATA"),
        _ => (
            "XDG_DATA_HOME",
            ".local/share",
            "Library/Application Support",
            "APPDATA",
        ),
    };
    match () {
        _ if cfg!(test) => std::env::temp_dir().join(format!("navify-test-{}", std::process::id())),
        _ if cfg!(windows) => env(win).expect("The system has no application data directory."),
        _ if cfg!(target_os = "macos") => home().join(mac),
        _ => env(xdg).unwrap_or_else(|| home().join(unix)),
    }
}

fn path() -> PathBuf {
    dir("config").join("navify/config.json")
}

pub(crate) fn write(path: &Path, bytes: &[u8], private: bool) -> std::io::Result<()> {
    use std::io::Write;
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
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!("navify-{}-{n}.tmp", std::process::id()));
        match options.open(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let result = file
        .write_all(bytes)
        .and_then(|()| if private { file.sync_all() } else { Ok(()) });
    drop(file);
    let result = result.and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

impl Config {
    pub fn load() -> Self {
        let p = path();
        let s = match std::fs::read_to_string(&p) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            r => r.map_err(anyhow::Error::from),
        };
        s.and_then(|s| Ok(serde_json::from_str(&s)?))
            .unwrap_or_else(|e| panic!("Cannot read the configuration file {}: {e}", p.display()))
    }

    pub fn save(&self) -> Result<()> {
        Ok(write(&path(), &serde_json::to_vec_pretty(self)?, true)?)
    }
}

fn entry(server_id: &str) -> Result<keyring_core::Entry> {
    #[cfg(target_os = "macos")]
    let s = apple_native_keyring_store::keychain::Store::new();
    #[cfg(target_os = "windows")]
    let s = windows_native_keyring_store::Store::new();
    #[cfg(all(unix, not(target_os = "macos")))]
    let s = dbus_secret_service_keyring_store::Store::new();
    keyring_core::set_default_store(s.context("The credential store is not available.")?);
    keyring_core::Entry::new("navify", server_id).context("Could not access the credential store.")
}

pub fn remember(server_id: &str, password: &str) -> Result<()> {
    entry(server_id)?
        .set_password(password)
        .context("Could not store the password.")
}

pub fn recall(server_id: &str) -> Result<Option<String>> {
    match entry(server_id)?.get_password() {
        Err(keyring_core::Error::NoEntry) => Ok(None),
        r => r.map(Some).context("Could not read the password."),
    }
}

pub fn forget(server_id: &str) -> Result<()> {
    match entry(server_id)?.delete_credential() {
        Err(keyring_core::Error::NoEntry) => Ok(()),
        r => r.context("Could not delete the password."),
    }
}
