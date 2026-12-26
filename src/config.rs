use std::sync::atomic::{AtomicUsize, Ordering};
use std::{io::ErrorKind, io::Write, path::Path, path::PathBuf};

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
    let mut s = Settings::deserialize(data)?;
    let keys = s.keys.values_mut();
    keys.filter(|c| crate::app::fixed(c))
        .for_each(String::clear);
    s.sanitize();
    Ok(s)
}

type Range = std::ops::RangeInclusive<f32>;

pub(crate) trait Bound<T> {
    fn fit(&self, value: T, default: T) -> T;
}

impl Bound<f32> for Range {
    fn fit(&self, value: f32, default: f32) -> f32 {
        match value.is_finite() {
            true => value.clamp(*self.start(), *self.end()),
            false => default,
        }
    }
}

impl Bound<u8> for std::ops::RangeInclusive<u8> {
    fn fit(&self, value: u8, _: u8) -> u8 {
        value.clamp(*self.start(), *self.end())
    }
}

impl<const N: usize> Bound<f32> for [f32; N] {
    fn fit(&self, value: f32, default: f32) -> f32 {
        if !value.is_finite() {
            return default;
        }
        self.iter()
            .copied()
            .min_by(|a, b| (a - value).abs().total_cmp(&(b - value).abs()))
            .unwrap_or(default)
    }
}

impl<const N: usize> Bound<u32> for [u32; N] {
    fn fit(&self, value: u32, default: u32) -> u32 {
        if self.contains(&value) {
            value
        } else {
            default
        }
    }
}

macro_rules! settings {
    ($($field:ident: $ty:ty = $value:expr
        $(=> $allowed:expr $(=> $name:ident: $cty:ty)?)?
        $(; $oname:ident: $octy:ty = $opts:expr)?),+ $(,)?) => {
        #[derive(Clone, Debug, Serialize, Deserialize)]
        #[serde(default)]
        pub struct Settings { $(pub $field: $ty,)+ }

        impl Default for Settings {
            fn default() -> Self { Self { $($field: $value,)+ } }
        }

        impl Settings {
            pub(crate) const VOLUME: f32 = 0.8;
            pub(crate) const WINDOW: Range = 400.0..=16384.0;
            pub(crate) const PANELS: (Range, Range) = (280.0..=480.0, 280.0..=420.0);
            $($($(pub(crate) const $name: $cty = $allowed;)?)?)+
            $($(pub(crate) const $oname: $octy = $opts;)?)+

            pub fn check(&self) -> Result<(), &'static str> {
                let ok = Self::PANELS.0.contains(&self.panels.0)
                    && Self::PANELS.1.contains(&self.panels.1)
                    && Self::WINDOW.contains(&self.window.0)
                    && Self::WINDOW.contains(&self.window.1)
                    $($(&& ($allowed).contains(&self.$field))?)+
                    $($(&& Self::$oname.iter().any(|(k, _)| *k == self.$field))?)+;
                ok.then_some(()).ok_or("A value in the settings is out of range.")
            }

            pub fn sanitize(&mut self) {
                self.panels = (
                    Self::PANELS.0.fit(self.panels.0, 300.0),
                    Self::PANELS.1.fit(self.panels.1, 320.0),
                );
                self.window = (
                    Self::WINDOW.fit(self.window.0, 1280.0),
                    Self::WINDOW.fit(self.window.1, 800.0),
                );
                $($(self.$field = ($allowed).fit(self.$field, $value);)?)+
                $($(if !Self::$oname.iter().any(|(k, _)| *k == self.$field) {
                    self.$field = $value;
                })?)+
            }
        }
    };
}

settings! {
    replaygain: String = "track".into();
        REPLAYGAIN: [(&str, &str); 3] = [("off", "Off"), ("track", "Track"), ("album", "Album")],
    preamp_db: f32 = 0.0 => -15.0..=15.0 => GAIN: Range,
    crossfade_secs: f32 = 0.0 => 0.0..=12.0 => CROSSFADE: Range,
    volume: f32 = Self::VOLUME => 0.0..=1.0,
    transcode_format: String = String::new();
        FORMATS: [(&str, &str); 4] = [("", "Original"), ("mp3", "MP3"), ("opus", "Opus"), ("aac", "AAC")],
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
    play_mode: u8 = 0;
        PLAY_MODES: [(u8, &str); 4] = [(0, "Play now"), (3, "Add next"), (2, "Add to the end"), (1, "Shuffle")],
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
    lyrics_align: u8 = 0; ALIGNS: [(u8, &str); 3] = [(0, "Left"), (1, "Center"), (2, "Right")],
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
    let same = path.symlink_metadata().is_ok_and(|m| {
        #[cfg(unix)]
        if private && std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o777 != 0o600 {
            return false;
        }
        m.is_file() && m.len() == bytes.len() as u64
    });
    if same && std::fs::read(path).ok().as_deref() == Some(bytes) {
        return Ok(());
    }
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
        Self::load_from(&path())
    }

    pub(crate) fn load_from(path: &Path) -> Self {
        let dir = path.parent().expect("a config folder");
        crate::api::prune(crate::api::cache_files(dir), u64::MAX);
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Self::default(),
            Err(e) => {
                eprintln!("Could not read {}: {e}.", path.display());
                return Self::default();
            }
        };
        let mut config: Self = match serde_json::from_str(&text) {
            Ok(config) => config,
            Err(e) => {
                eprintln!("Could not read {}: {e}.", path.display());
                let backup = || {
                    let bak = path.with_added_extension("bak");
                    let mut to = bak.clone();
                    let mut i = 0;
                    while to.try_exists()? {
                        i += 1;
                        to = bak.with_added_extension(i.to_string());
                    }
                    std::fs::rename(path, &to).map(|()| to)
                };
                match backup() {
                    Ok(to) => eprintln!("Moved the file to {}.", to.display()),
                    Err(e) => eprintln!("Could not back up the file. {e}"),
                }
                return Self::default();
            }
        };
        config.servers.retain(|s| crate::api::valid_url(&s.url));
        if !config
            .active
            .as_ref()
            .is_some_and(|id| config.servers.iter().any(|s| s.id == *id))
        {
            config.active = None;
        }
        config
    }

    pub fn save(&self) -> Result<()> {
        Ok(write(&path(), &serde_json::to_vec_pretty(self)?, true)?)
    }
}

fn entry(server_id: &str) -> Result<keyring_core::Entry> {
    #[cfg(target_os = "macos")]
    let store = apple_native_keyring_store::keychain::Store::new();
    #[cfg(target_os = "windows")]
    let store = windows_native_keyring_store::Store::new();
    #[cfg(all(unix, not(target_os = "macos")))]
    let store = dbus_secret_service_keyring_store::Store::new_with_configuration(
        &std::collections::HashMap::from([("connect-timeout", "5")]),
    );
    let store = store.context("The credential store is not available.")?;
    keyring_core::api::CredentialStoreApi::build(&*store, "navify", server_id, None)
        .context("Could not access the credential store.")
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
