use std::io::{self, ErrorKind::WouldBlock, Write};
use std::os::unix::{io::AsRawFd, net::UnixStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use dbus::arg::{PropMap, RefArg, Variant};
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
    service: Option<Service>,
}

struct Service {
    wake: UnixStream,
    state: Shared,
    thread: JoinHandle<Result<(), Error>>,
}

type Clock = Box<dyn Fn() -> f32 + Send>;
type Shared = Arc<Mutex<State>>;
type Value = Box<dyn RefArg>;

struct Metadata {
    id: dbus::Path<'static>,
    duration: Option<i64>,
    artist: Option<String>,
    texts: [(&'static str, Option<String>); 3],
}

struct State {
    handler: Box<dyn Fn(MediaControlEvent) + Send>,
    metadata: Metadata,
    status: &'static str,
    clock: Clock,
    volume: f64,
    can: [bool; 3],
    changed: Vec<&'static str>,
    seeked: bool,
    stop: bool,
}

impl From<MediaMetadata<'_>> for Metadata {
    fn from(value: MediaMetadata<'_>) -> Self {
        let hex = |id: &str| id.bytes().map(|b| format!("{b:02x}")).collect::<String>();
        let path = value.id.map_or_else(
            || "/org/mpris/MediaPlayer2/TrackList/NoTrack".into(),
            |id| format!("/org/navify/track/{}", hex(id)),
        );
        let duration = value.duration.map(|d| d.as_micros());
        let texts = [
            ("mpris:artUrl", value.cover_url),
            ("xesam:title", value.title),
            ("xesam:album", value.album),
        ];
        Self {
            id: path.into(),
            duration: duration.map(|micros| micros.min(i64::MAX as u128) as i64),
            artist: value.artist.map(str::to_owned),
            texts: texts.map(|(key, text)| (key, text.map(str::to_owned))),
        }
    }
}

impl Metadata {
    fn properties(&self) -> PropMap {
        let mut properties: Vec<(&str, Value)> = vec![("mpris:trackid", Box::new(self.id.clone()))];
        if let Some(duration) = self.duration {
            properties.push(("mpris:length", Box::new(duration)));
        }
        if let Some(artist) = &self.artist {
            properties.push(("xesam:artist", Box::new(vec![artist.clone()])));
        }
        for (key, text) in &self.texts {
            let text = text.clone().map(|text| (*key, Box::new(text) as Value));
            properties.extend(text);
        }
        let properties = properties.into_iter();
        properties
            .map(|(key, value)| (key.to_owned(), Variant(value)))
            .collect()
    }
}

impl State {
    fn position(&self) -> i64 {
        Duration::from_secs_f32((self.clock)().max(0.0)).as_micros() as i64
    }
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
        self.detach();
        let mut channel = Channel::get_private(BusType::Session)?;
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
            metadata: MediaMetadata::default().into(),
            status: "Stopped",
            clock: Box::new(|| 0.0),
            volume: 1.0,
            can: [false; 3],
            changed: Vec::new(),
            seeked: false,
            stop: false,
        }));
        let shared = state.clone();
        let thread = std::thread::Builder::new()
            .name("mpris".to_string())
            .spawn(move || run_service(&conn, &shared, woken))
            .map_err(io_error)?;
        self.service = Some(Service {
            wake,
            state,
            thread,
        });
        Ok(())
    }

    pub fn set_playback(&mut self, playback: MediaPlayback) -> Result<(), Error> {
        self.update(|state| {
            state.changed.push("PlaybackStatus");
            state.status = match playback {
                MediaPlayback::Playing { .. } => "Playing",
                MediaPlayback::Paused { .. } => "Paused",
                MediaPlayback::Stopped => "Stopped",
            };
        })
    }

    pub fn set_metadata(&mut self, metadata: MediaMetadata) -> Result<(), Error> {
        self.update(|state| {
            state.changed.push("Metadata");
            state.metadata = metadata.into();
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
                state.changed.push("Volume");
            }
            let changed = CAN.into_iter().filter(|&(_, i)| state.can[i] != can[i]);
            state.changed.extend(changed.map(|(name, _)| name));
            (state.volume, state.can) = (volume, can);
        })
    }

    fn update(&mut self, change: impl FnOnce(&mut State)) -> Result<(), Error> {
        let Some(service) = &mut self.service else {
            return Err(Error::new_failed("The media controls are not attached"));
        };
        if service.thread.is_finished() {
            return Err(Error::new_failed("The media controls stopped"));
        }
        change(&mut lock(&service.state));
        unless_blocked(service.wake.write(&[1]))
    }

    fn detach(&mut self) {
        drop(self.update(|state| state.stop = true));
        if let Some(service) = self.service.take() {
            drop(service.thread.join());
        }
    }
}

impl Drop for MediaControls {
    fn drop(&mut self) {
        self.detach();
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

fn send_changes(state: &mut State, conn: &Connection) -> Result<(), ()> {
    let path = PATH.into();
    let mut changed_properties = PropMap::new();
    for name in state.changed.drain(..) {
        let value: Value = match name {
            "Metadata" => Box::new(state.metadata.properties()),
            "PlaybackStatus" => Box::new(state.status.to_owned()),
            "Volume" => Box::new(state.volume),
            _ => {
                let can = CAN.into_iter().find(|(can, _)| *can == name);
                Box::new(state.can[can.expect("a known property").1])
            }
        };
        changed_properties.insert(name.to_owned(), Variant(value));
    }
    if !changed_properties.is_empty() {
        let signal = PropertiesPropertiesChanged {
            interface_name: PLAYER.into(),
            changed_properties,
            invalidated_properties: Vec::new(),
        };
        conn.send(signal.to_emit_message(&path))?;
    }
    if std::mem::take(&mut state.seeked) {
        let signal = dbus::Message::signal(&path, &PLAYER.into(), &"Seeked".into());
        conn.send(signal.append1(state.position()))?;
    }
    Ok(())
}

fn run_service(conn: &Connection, state: &Shared, mut woken: UnixStream) -> Result<(), Error> {
    let mut crossroads = register(state.clone());
    conn.start_receive(
        MatchRule::new_method_call(),
        Box::new(move |message, conn| {
            let _ = crossroads.handle_message(message, conn);
            true
        }),
    );
    loop {
        while conn.process(Duration::ZERO)? {}
        {
            let mut state = lock(state);
            let sent = send_changes(&mut state, conn);
            sent.map_err(|()| Error::new_failed("Could not send the media properties"))?;
            if state.stop {
                return Ok(());
            }
        }
        let watch = conn.channel().watch();
        let poll = |fd, read, write| libc::pollfd {
            fd,
            events: libc::POLLERR
                | libc::POLLHUP
                | if read { libc::POLLIN } else { 0 }
                | if write { libc::POLLOUT } else { 0 },
            revents: 0,
        };
        let mut fds = [
            poll(woken.as_raw_fd(), true, false),
            poll(watch.fd, watch.read, watch.write),
        ];
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) } < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(io_error(e));
        }
        if fds[0].revents != 0 {
            unless_blocked(io::copy(&mut woken, &mut io::sink()))?;
        }
        if fds[1].revents != 0 {
            let read = conn.channel().read_write(Some(Duration::ZERO));
            read.map_err(|()| Error::new_failed("The D-Bus connection closed"))?;
        }
    }
}

fn register(state: Shared) -> Crossroads {
    let add_methods = |b: &mut IfaceBuilder<Shared>, methods: &[(&'static str, _)]| {
        for (name, event) in methods {
            let event: MediaControlEvent = Clone::clone(event);
            b.method(*name, (), (), move |_, state, _: ()| {
                (lock(state).handler)(event.clone());
                Ok(())
            });
        }
    };
    let mut crossroads = Crossroads::new();
    let root = crossroads.register("org.mpris.MediaPlayer2", |b: &mut IfaceBuilder<Shared>| {
        b.property("Identity").get(|_, _| Ok("navify".to_owned()));
        for (name, value) in [
            ("CanQuit", true),
            ("CanRaise", true),
            ("HasTracklist", false),
        ] {
            b.property(name).get(move |_, _| Ok(value));
        }
        for name in ["SupportedUriSchemes", "SupportedMimeTypes"] {
            b.property(name).get(|_, _| Ok(Vec::<String>::new()));
        }
        let methods = [
            ("Raise", MediaControlEvent::Raise),
            ("Quit", MediaControlEvent::Quit),
        ];
        add_methods(b, &methods);
    });
    let player = crossroads.register(PLAYER, |b: &mut IfaceBuilder<Shared>| {
        let methods = [
            ("Next", MediaControlEvent::Next),
            ("Previous", MediaControlEvent::Previous),
            ("Pause", MediaControlEvent::Pause),
            ("PlayPause", MediaControlEvent::Toggle),
            ("Stop", MediaControlEvent::Stop),
            ("Play", MediaControlEvent::Play),
        ];
        add_methods(b, &methods);
        b.signal::<(i64,), _>("Seeked", ("Position",));
        b.method("Seek", ("Offset",), (), |_, state, (offset,): (i64,)| {
            let direction = match offset > 0 {
                true => SeekDirection::Forward,
                false => SeekDirection::Backward,
            };
            let offset = Duration::from_micros(offset.unsigned_abs());
            (lock(state).handler)(MediaControlEvent::SeekBy(direction, offset));
            Ok(())
        });
        let set_position = |_: &mut _, state: &mut Shared, (track, at): (dbus::Path, i64)| {
            let state = lock(state);
            let end = state.metadata.duration.unwrap_or(i64::MAX);
            if track == state.metadata.id && (0..=end).contains(&at) {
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
            .get(|_, state| Ok(lock(state).metadata.properties()))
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
