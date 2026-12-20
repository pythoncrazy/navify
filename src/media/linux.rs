use std::io::ErrorKind::{Interrupted, WouldBlock};
use std::io::{self, Write};
use std::mem::take;
use std::os::unix::{io::AsRawFd, net::UnixStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use SeekDirection::{Backward, Forward};
use dbus::arg::{PropMap, RefArg, Variant, prop_cast};
use dbus::blocking::Connection;
use dbus::blocking::stdintf::org_freedesktop_dbus::PropertiesPropertiesChanged;
use dbus::blocking::stdintf::org_freedesktop_dbus::RequestNameReply::PrimaryOwner;
use dbus::channel::{BusType, Channel, MatchingReceiver, Sender};
use dbus::message::{MatchRule, SignalArgs};
use dbus_crossroads::{Crossroads, IfaceBuilder};

const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const CAN: [(&str, usize); 5] = [
    ("CanPlay", 0),
    ("CanPause", 0),
    ("CanGoPrevious", 0),
    ("CanSeek", 1),
    ("CanGoNext", 2),
];

pub type Error = dbus::Error;

pub enum MediaPlayback {
    Stopped,
    Paused { progress: Option<MediaPosition> },
    Playing { progress: Option<MediaPosition> },
}

#[derive(Default)]
pub struct MediaMetadata<'a> {
    pub id: Option<&'a str>,
    pub title: Option<&'a str>,
    pub album: Option<&'a str>,
    pub artist: Option<&'a str>,
    pub cover_url: Option<&'a str>,
    pub duration: Option<Duration>,
}

#[derive(Clone, Debug)]
pub enum MediaControlEvent {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    Stop,
    Seek(SeekDirection),
    SeekBy(SeekDirection, Duration),
    SetPosition(MediaPosition),
    SetVolume(f64),
    Raise,
    Quit,
}

#[derive(Clone, Copy, Debug)]
pub struct MediaPosition(pub Duration);

#[derive(Clone, Copy, Debug)]
pub enum SeekDirection {
    Forward,
    Backward,
}

pub struct PlatformConfig<'a> {
    pub display_name: &'a str,
    pub dbus_name: &'a str,
    pub hwnd: Option<*mut std::ffi::c_void>,
}

pub struct MediaControls {
    bus_name: String,
    service: Option<(UnixStream, Shared, JoinHandle<Option<()>>)>,
}

type Clock = Box<dyn Fn() -> f32 + Send>;
type Shared = Arc<Mutex<State>>;
type Value = Box<dyn RefArg>;

struct State {
    handler: Box<dyn Fn(MediaControlEvent) + Send>,
    metadata: PropMap,
    status: &'static str,
    clock: Clock,
    volume: f64,
    can: [bool; 3],
    changed: PropMap,
    seeked: bool,
    stop: bool,
}

impl State {
    fn position(&self) -> i64 {
        Duration::from_secs_f32((self.clock)().max(0.0)).as_micros() as i64
    }

    fn metadata(&self) -> PropMap {
        let all = self.metadata.iter();
        all.map(|(key, value)| (key.clone(), Variant(value.0.box_clone())))
            .collect()
    }

    fn change(&mut self, name: &str, value: impl RefArg + 'static) {
        let value = Variant(Box::new(value) as Value);
        self.changed.insert(name.to_owned(), value);
    }
}

fn properties(metadata: MediaMetadata) -> PropMap {
    let hex = |id: &str| id.bytes().map(|b| format!("{b:02x}")).collect::<String>();
    let track = match metadata.id.filter(|id| !id.is_empty()) {
        Some(id) => dbus::Path::from(format!("/org/navify/track/{}", hex(id))),
        None => "/org/mpris/MediaPlayer2/TrackList/NoTrack".into(),
    };
    let text = |text: Option<&str>| Some(Box::new(text?.to_owned()) as Value);
    let micros = |d: Duration| Box::new(d.as_micros().min(i64::MAX as u128) as i64) as Value;
    let names = |name: &str| Box::new(vec![name.to_owned()]) as Value;
    let properties = [
        ("mpris:trackid", Some(Box::new(track) as Value)),
        ("mpris:length", metadata.duration.map(micros)),
        ("mpris:artUrl", text(metadata.cover_url)),
        ("xesam:title", text(metadata.title)),
        ("xesam:album", text(metadata.album)),
        ("xesam:artist", metadata.artist.map(names)),
    ];
    let properties = properties.map(|(key, value)| Some((key.to_owned(), Variant(value?))));
    properties.into_iter().flatten().collect()
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().expect("media state")
}

impl MediaControls {
    pub fn new(config: PlatformConfig) -> Result<Self, Error> {
        Ok(Self {
            bus_name: format!("org.mpris.MediaPlayer2.{}", config.dbus_name),
            service: None,
        })
    }

    pub fn attach(
        &mut self,
        handler: impl Fn(MediaControlEvent) + Send + 'static,
    ) -> Result<(), Error> {
        self.serve(Channel::get_private(BusType::Session)?, handler)
    }

    fn serve(
        &mut self,
        mut channel: Channel,
        handler: impl Fn(MediaControlEvent) + Send + 'static,
    ) -> Result<(), Error> {
        channel.set_watch_enabled(true);
        let conn = Connection::from(channel);
        if conn.request_name(&self.bus_name, false, true, true)? != PrimaryOwner {
            let name = format!("{}.instance{}", self.bus_name, std::process::id());
            conn.request_name(name, false, true, true)?;
        }
        let (wake, woken) = UnixStream::pair().map_err(io_error)?;
        wake.set_nonblocking(true).map_err(io_error)?;
        woken.set_nonblocking(true).map_err(io_error)?;
        let state = Arc::new(Mutex::new(State {
            handler: Box::new(handler),
            metadata: properties(MediaMetadata::default()),
            status: "Stopped",
            clock: Box::new(|| 0.0),
            volume: 1.0,
            can: [false; 3],
            changed: PropMap::new(),
            seeked: false,
            stop: false,
        }));
        let shared = state.clone();
        let thread = std::thread::Builder::new()
            .name("mpris".to_string())
            .spawn(move || run_service(&conn, &shared, woken))
            .map_err(io_error)?;
        self.service = Some((wake, state, thread));
        Ok(())
    }

    pub fn set_playback(&mut self, playback: MediaPlayback) -> Result<(), Error> {
        let status = match playback {
            MediaPlayback::Playing { .. } => "Playing",
            MediaPlayback::Paused { .. } => "Paused",
            MediaPlayback::Stopped => "Stopped",
        };
        self.update(|state| {
            if state.status != status {
                state.status = status;
                state.change("PlaybackStatus", status.to_owned());
            }
        })
    }

    pub fn set_metadata(&mut self, metadata: MediaMetadata) -> Result<(), Error> {
        self.update(|state| {
            state.metadata = properties(metadata);
            state.change("Metadata", state.metadata());
        })
    }

    pub fn set_clock(&mut self, clock: Clock, moved: bool) -> Result<(), Error> {
        self.update(|state| {
            state.clock = clock;
            state.seeked |= moved;
        })
    }

    pub fn set_controls(&mut self, volume: f64, can: [bool; 3]) -> Result<(), Error> {
        self.update(|state| {
            if state.volume != volume {
                state.change("Volume", volume);
            }
            for (name, i) in CAN {
                if state.can[i] != can[i] {
                    state.change(name, can[i]);
                }
            }
            (state.volume, state.can) = (volume, can);
        })
    }

    fn update(&mut self, change: impl FnOnce(&mut State)) -> Result<(), Error> {
        let service = self.service.as_mut().filter(|s| !s.2.is_finished());
        let Some((wake, state, _)) = service else {
            return Err(Error::new_failed("The media controls stopped"));
        };
        change(&mut lock(state));
        unless_blocked(wake.write(&[1]))
    }
}

impl Drop for MediaControls {
    fn drop(&mut self) {
        drop(self.update(|state| state.stop = true));
        if let Some((_, _, thread)) = self.service.take() {
            drop(thread.join());
        }
    }
}

fn io_error(e: io::Error) -> Error {
    Error::new_failed(&e.to_string())
}

fn unless_blocked<T>(result: io::Result<T>) -> Result<(), Error> {
    match result {
        Err(e) if e.kind() != WouldBlock => Err(io_error(e)),
        _ => Ok(()),
    }
}

fn run_service(conn: &Connection, state: &Shared, mut woken: UnixStream) -> Option<()> {
    let path = PATH.into();
    let mut crossroads = register(state.clone());
    conn.start_receive(
        MatchRule::new_method_call(),
        Box::new(move |message, conn| {
            let _ = crossroads.handle_message(message, conn);
            true
        }),
    );
    loop {
        while conn.process(Duration::ZERO).ok()? {}
        {
            let mut state = lock(state);
            if !state.changed.is_empty() {
                let signal = PropertiesPropertiesChanged {
                    interface_name: PLAYER.into(),
                    changed_properties: take(&mut state.changed),
                    invalidated_properties: Vec::new(),
                };
                conn.send(signal.to_emit_message(&path)).ok()?;
            }
            if take(&mut state.seeked) {
                let signal = dbus::Message::signal(&path, &PLAYER.into(), &"Seeked".into());
                conn.send(signal.append1(state.position())).ok()?;
            }
            if state.stop {
                return Some(());
            }
        }
        let watch = conn.channel().watch();
        let poll = |fd, read, write| libc::pollfd {
            fd,
            events: (i16::from(read) * libc::POLLIN) | (i16::from(write) * libc::POLLOUT),
            revents: 0,
        };
        let mut fds = [
            poll(woken.as_raw_fd(), true, false),
            poll(watch.fd, watch.read, watch.write),
        ];
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
        if ready < 0 && io::Error::last_os_error().kind() != Interrupted {
            return None;
        }
        if fds[0].revents != 0 {
            unless_blocked(io::copy(&mut woken, &mut io::sink())).ok()?;
        }
        if fds[1].revents != 0 {
            conn.channel().read_write(Some(Duration::ZERO)).ok()?;
        }
    }
}

fn add_method(b: &mut IfaceBuilder<Shared>, name: &'static str, event: MediaControlEvent) {
    b.method(name, (), (), move |_, state, _: ()| {
        (lock(state).handler)(event.clone());
        Ok(())
    });
}

fn register(state: Shared) -> Crossroads {
    let mut crossroads = Crossroads::new();
    let root = crossroads.register("org.mpris.MediaPlayer2", |b: &mut IfaceBuilder<Shared>| {
        for (name, value) in [("Identity", "Navify"), ("DesktopEntry", "navify")] {
            b.property(name).get(move |_, _| Ok(value.to_owned()));
        }
        b.property("HasTracklist").get(|_, _| Ok(false));
        for name in ["CanQuit", "CanRaise"] {
            b.property(name).get(|_, _| Ok(true));
        }
        for name in ["SupportedUriSchemes", "SupportedMimeTypes"] {
            b.property(name).get(|_, _| Ok(Vec::<String>::new()));
        }
        add_method(b, "Raise", MediaControlEvent::Raise);
        add_method(b, "Quit", MediaControlEvent::Quit);
    });
    let player = crossroads.register(PLAYER, |b: &mut IfaceBuilder<Shared>| {
        add_method(b, "Next", MediaControlEvent::Next);
        add_method(b, "Previous", MediaControlEvent::Previous);
        add_method(b, "Pause", MediaControlEvent::Pause);
        add_method(b, "PlayPause", MediaControlEvent::Toggle);
        add_method(b, "Stop", MediaControlEvent::Stop);
        add_method(b, "Play", MediaControlEvent::Play);
        b.signal::<(i64,), _>("Seeked", ("Position",));
        b.method("Seek", ("Offset",), (), |_, state, (offset,): (i64,)| {
            let direction = if offset > 0 { Forward } else { Backward };
            let time = Duration::from_micros(offset.unsigned_abs());
            if offset != 0 {
                (lock(state).handler)(MediaControlEvent::SeekBy(direction, time));
            }
            Ok(())
        });
        let set_position = |_: &mut _, state: &mut Shared, (track, at): (dbus::Path, i64)| {
            let state = lock(state);
            let end = prop_cast(&state.metadata, "mpris:length").copied();
            let same = prop_cast(&state.metadata, "mpris:trackid") == Some(&track);
            if same && (0..=end.unwrap_or(i64::MAX)).contains(&at) {
                let at = MediaPosition(Duration::from_micros(at as u64));
                (state.handler)(MediaControlEvent::SetPosition(at));
            }
            Ok(())
        };
        b.method("SetPosition", ("TrackId", "Position"), (), set_position);
        b.method("OpenUri", ("Uri",), (), |_, _, _: (String,)| Ok(()));
        for name in ["Rate", "MinimumRate", "MaximumRate"] {
            b.property(name).get(|_, _| Ok(1.0));
        }
        b.property("CanControl").get(|_, _| Ok(true));
        for (name, i) in CAN {
            b.property(name)
                .get(move |_, state| Ok(lock(state).can[i]))
                .emits_changed_true();
        }
        b.property("PlaybackStatus")
            .get(|_, state| Ok(lock(state).status.to_owned()))
            .emits_changed_true();
        b.property("Metadata")
            .get(|_, state| Ok(lock(state).metadata()))
            .emits_changed_true();
        b.property("Volume")
            .get(|_, state| Ok(lock(state).volume))
            .set(|_, state, volume: f64| {
                (lock(state).handler)(MediaControlEvent::SetVolume(volume));
                Ok(None)
            })
            .emits_changed_true();
        b.property("Position")
            .get(|_, state| Ok(lock(state).position()))
            .emits_changed_false();
    });
    crossroads.insert(PATH, &[root, player], state);
    crossroads
}

#[test]
fn a_song_with_no_id_is_no_track() {
    let metadata = MediaMetadata {
        id: Some(""),
        ..Default::default()
    };
    let mut all = properties(metadata);
    let track = all.remove("mpris:trackid").expect("a track id");
    let no_track = Some("/org/mpris/MediaPlayer2/TrackList/NoTrack");
    assert_eq!(track.0.as_str(), no_track);
}

#[cfg(test)]
mod tests;
