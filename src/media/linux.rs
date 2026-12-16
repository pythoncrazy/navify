use std::io::{self, ErrorKind::WouldBlock, Write};
use std::os::unix::{io::AsRawFd, net::UnixStream};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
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
    updates: mpsc::Sender<Update>,
    thread: JoinHandle<Result<(), Error>>,
}

type Clock = Box<dyn Fn() -> f32 + Send>;
type Handler = Box<dyn Fn(MediaControlEvent) + Send>;

enum Update {
    Metadata(Metadata),
    Playback(MediaPlayback),
    Clock(Clock, bool),
    Controls(f64, [bool; 3]),
    Stop,
}

struct Metadata {
    id: dbus::Path<'static>,
    title: Option<String>,
    album: Option<String>,
    artist: Option<String>,
    cover_url: Option<String>,
    duration: Option<i64>,
}

struct State {
    metadata: Metadata,
    status: &'static str,
    clock: Clock,
    volume: f64,
    can: [bool; 3],
}

struct Bus {
    state: Arc<Mutex<State>>,
    handler: Handler,
}

impl From<MediaMetadata<'_>> for Metadata {
    fn from(value: MediaMetadata<'_>) -> Self {
        let hex = |id: &str| id.bytes().map(|b| format!("{b:02x}")).collect::<String>();
        let path = value.id.map_or_else(
            || "/org/mpris/MediaPlayer2/TrackList/NoTrack".into(),
            |id| format!("/org/navify/track/{}", hex(id)),
        );
        Self {
            id: path.into(),
            title: value.title.map(str::to_owned),
            album: value.album.map(str::to_owned),
            artist: value.artist.map(str::to_owned),
            cover_url: value.cover_url.map(str::to_owned),
            duration: value
                .duration
                .map(|d| d.as_micros().min(i64::MAX as u128) as i64),
        }
    }
}

impl Metadata {
    fn properties(&self) -> PropMap {
        fn boxed(value: impl RefArg + 'static) -> Variant<Box<dyn RefArg>> {
            Variant(Box::new(value))
        }
        let artists = self.artist.clone().map(|artist| vec![artist]);
        [
            ("mpris:trackid", Some(boxed(self.id.clone()))),
            ("mpris:length", self.duration.map(boxed)),
            ("mpris:artUrl", self.cover_url.clone().map(boxed)),
            ("xesam:title", self.title.clone().map(boxed)),
            ("xesam:artist", artists.map(boxed)),
            ("xesam:album", self.album.clone().map(boxed)),
        ]
        .into_iter()
        .filter_map(|(key, value)| Some((key.to_owned(), value?)))
        .collect()
    }
}

impl State {
    fn position(&self) -> i64 {
        Duration::from_secs_f32((self.clock)().max(0.0)).as_micros() as i64
    }
}

impl Bus {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("media state")
    }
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
        let (updates, rx) = mpsc::channel();
        let (wake, woken) = UnixStream::pair().map_err(io_error)?;
        wake.set_nonblocking(true).map_err(io_error)?;
        woken.set_nonblocking(true).map_err(io_error)?;
        let thread = std::thread::Builder::new()
            .name("mpris".to_string())
            .spawn(move || run_service(conn, rx, woken, Box::new(handler)))
            .map_err(io_error)?;
        self.service = Some(Service {
            wake,
            updates,
            thread,
        });
        Ok(())
    }

    pub fn set_playback(&mut self, playback: MediaPlayback) -> Result<(), Error> {
        self.send(Update::Playback(playback))
    }

    pub fn set_metadata(&mut self, metadata: MediaMetadata) -> Result<(), Error> {
        self.send(Update::Metadata(metadata.into()))
    }

    pub fn set_clock(&mut self, clock: Clock, moved: bool) -> Result<(), Error> {
        self.send(Update::Clock(clock, moved))
    }

    pub fn set_controls(&mut self, volume: f64, can: [bool; 3]) -> Result<(), Error> {
        self.send(Update::Controls(volume, can))
    }

    fn send(&mut self, update: Update) -> Result<(), Error> {
        let Some(service) = &mut self.service else {
            return Err(Error::new_failed("The media controls are not attached"));
        };
        let sent = service.updates.send(update);
        sent.map_err(|_| Error::new_failed("The media controls stopped"))?;
        unless_blocked(service.wake.write(&[1]))
    }

    fn detach(&mut self) {
        if let Some(mut service) = self.service.take() {
            drop(service.updates.send(Update::Stop));
            drop(service.wake.write(&[1]));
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

fn apply_updates(
    rx: &mpsc::Receiver<Update>,
    state: &Mutex<State>,
    conn: &Connection,
) -> Result<bool, Error> {
    let mut changed = PropMap::new();
    let mut change = |name: &str, value: Box<dyn RefArg>| {
        changed.insert(name.to_owned(), Variant(value));
    };
    let (mut stop, mut seeked) = (false, false);
    while let Ok(update) = rx.try_recv() {
        let mut state = state.lock().expect("media state");
        match update {
            Update::Metadata(metadata) => {
                change("Metadata", Box::new(metadata.properties()));
                state.metadata = metadata;
            }
            Update::Playback(playback) => {
                state.status = match playback {
                    MediaPlayback::Playing { .. } => "Playing",
                    MediaPlayback::Paused { .. } => "Paused",
                    MediaPlayback::Stopped => "Stopped",
                };
                change("PlaybackStatus", Box::new(state.status.to_owned()));
            }
            Update::Clock(clock, moved) => {
                state.clock = clock;
                seeked |= moved;
            }
            Update::Controls(volume, can) => {
                if state.volume != volume {
                    change("Volume", Box::new(volume));
                }
                for (name, i) in CAN.into_iter().filter(|&(_, i)| state.can[i] != can[i]) {
                    change(name, Box::new(can[i]));
                }
                (state.volume, state.can) = (volume, can);
            }
            Update::Stop => stop = true,
        }
    }
    let path = PATH.into();
    let fail = |()| Error::new_failed("Could not send the media properties");
    if !changed.is_empty() {
        let signal = PropertiesPropertiesChanged {
            interface_name: PLAYER.into(),
            changed_properties: changed,
            invalidated_properties: Vec::new(),
        };
        conn.send(signal.to_emit_message(&path)).map_err(fail)?;
    }
    if seeked {
        let position = state.lock().expect("media state").position();
        let signal = dbus::Message::signal(&path, &PLAYER.into(), &"Seeked".into());
        conn.send(signal.append1(position)).map_err(fail)?;
    }
    Ok(stop)
}

fn run_service(
    conn: Connection,
    rx: mpsc::Receiver<Update>,
    mut woken: UnixStream,
    handler: Handler,
) -> Result<(), Error> {
    let state = Arc::new(Mutex::new(State {
        metadata: MediaMetadata::default().into(),
        status: "Stopped",
        clock: Box::new(|| 0.0),
        volume: 1.0,
        can: [false; 3],
    }));
    let mut crossroads = register(Bus {
        state: state.clone(),
        handler,
    });
    conn.start_receive(
        MatchRule::new_method_call(),
        Box::new(move |message, conn| {
            let _ = crossroads.handle_message(message, conn);
            true
        }),
    );
    loop {
        while conn.process(Duration::ZERO)? {}
        if apply_updates(&rx, &state, &conn)? {
            return Ok(());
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

fn register(bus: Bus) -> Crossroads {
    let add_methods = |b: &mut IfaceBuilder<Bus>, methods: &[(&'static str, _)]| {
        for (name, event) in methods {
            let event: MediaControlEvent = Clone::clone(event);
            b.method(*name, (), (), move |_, bus, _: ()| {
                (bus.handler)(event.clone());
                Ok(())
            });
        }
    };
    let mut crossroads = Crossroads::new();
    let root = crossroads.register("org.mpris.MediaPlayer2", |b: &mut IfaceBuilder<Bus>| {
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
    let player = crossroads.register(PLAYER, |b: &mut IfaceBuilder<Bus>| {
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
        b.method("Seek", ("Offset",), (), |_, bus, (offset,): (i64,)| {
            let direction = match offset > 0 {
                true => SeekDirection::Forward,
                false => SeekDirection::Backward,
            };
            let offset = Duration::from_micros(offset.unsigned_abs());
            (bus.handler)(MediaControlEvent::SeekBy(direction, offset));
            Ok(())
        });
        let set_position = |_: &mut _, bus: &mut Bus, (track, at): (dbus::Path, i64)| {
            let state = bus.state();
            let end = state.metadata.duration.unwrap_or(i64::MAX);
            if track == state.metadata.id && (0..=end).contains(&at) {
                let at = MediaPosition(Duration::from_micros(at as u64));
                (bus.handler)(MediaControlEvent::SetPosition(at));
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
                .get(move |_, bus| Ok(bus.state().can[i]))
                .emits_changed_true();
        }
        b.property("PlaybackStatus")
            .get(|_, bus| Ok(bus.state().status.to_owned()))
            .emits_changed_true();
        b.property("Metadata")
            .get(|_, bus| Ok(bus.state().metadata.properties()))
            .emits_changed_true();
        b.property("Volume")
            .get(|_, bus| Ok(bus.state().volume))
            .set(|_, bus, volume: f64| {
                (bus.handler)(MediaControlEvent::SetVolume(volume));
                Ok(None)
            })
            .emits_changed_true();
        b.property("Position")
            .get(|_, bus| Ok(bus.state().position()))
            .emits_changed_false();
    });
    crossroads.insert(PATH, &[root, player], bus);
    crossroads
}
