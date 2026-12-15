#[cfg(not(target_os = "linux"))]
pub use souvlaki::{
    Error, MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition,
    PlatformConfig, SeekDirection,
};

#[cfg(target_os = "linux")]
pub use linux::{
    Error, MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition,
    PlatformConfig, SeekDirection,
};

#[cfg(target_os = "linux")]
mod linux {
    use dbus::arg::{RefArg, Variant};
    use dbus::blocking::Connection;
    use dbus::blocking::stdintf::org_freedesktop_dbus::{
        PropertiesPropertiesChanged, RequestNameReply::PrimaryOwner,
    };
    use dbus::channel::{BusType, Channel, MatchingReceiver, Sender};
    use dbus::message::SignalArgs;
    use dbus_crossroads::{Crossroads, IfaceBuilder};
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::os::unix::io::AsRawFd;
    use std::os::unix::net::UnixStream;
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread::JoinHandle;
    use std::time::Duration;

    pub type Error = dbus::Error;

    #[derive(Clone, PartialEq, Eq, Debug)]
    pub enum MediaPlayback {
        Stopped,
        Paused { progress: Option<MediaPosition> },
        Playing { progress: Option<MediaPosition> },
    }

    #[derive(Clone, PartialEq, Eq, Debug, Default)]
    pub struct MediaMetadata<'a> {
        pub id: Option<&'a str>,
        pub title: Option<&'a str>,
        pub album: Option<&'a str>,
        pub artist: Option<&'a str>,
        pub cover_url: Option<&'a str>,
        pub duration: Option<Duration>,
    }

    #[derive(Clone, PartialEq, Debug)]
    #[non_exhaustive]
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
        SetShuffle(bool),
        OpenUri(String),
        Raise,
        Quit,
    }

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub struct MediaPosition(pub Duration);

    #[derive(Copy, Clone, PartialEq, Eq, Debug)]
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
        bus: String,
        wake: Option<UnixStream>,
        service: Option<Service>,
    }

    struct Service {
        events: mpsc::Sender<Internal>,
        thread: JoinHandle<Result<(), Error>>,
    }

    type Clock = Box<dyn Fn() -> f32 + Send>;

    enum Internal {
        Metadata(OwnedMetadata),
        Playback(MediaPlayback),
        Clock(Clock, bool),
        Controls(f64, [bool; 3]),
        Kill,
    }

    #[derive(Clone, PartialEq, Eq, Debug)]
    struct OwnedMetadata {
        id: dbus::Path<'static>,
        title: Option<String>,
        album: Option<String>,
        artist: Option<String>,
        cover_url: Option<String>,
        duration: Option<i64>,
    }

    struct State {
        metadata: OwnedMetadata,
        playback: MediaPlayback,
        clock: Clock,
        volume: f64,
        can: [bool; 3],
    }

    const CAN: [(&str, usize); 5] = [
        ("CanPlay", 0),
        ("CanPause", 0),
        ("CanGoPrevious", 0),
        ("CanSeek", 1),
        ("CanGoNext", 2),
    ];

    impl Default for State {
        fn default() -> Self {
            Self {
                metadata: MediaMetadata::default().into(),
                playback: MediaPlayback::Stopped,
                clock: Box::new(|| 0.0),
                volume: 1.0,
                can: [false; 3],
            }
        }
    }

    impl From<MediaMetadata<'_>> for OwnedMetadata {
        fn from(value: MediaMetadata<'_>) -> Self {
            let micros = |d: Duration| d.as_micros().min(i64::MAX as u128) as i64;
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
                duration: value.duration.map(micros),
            }
        }
    }

    impl MediaControls {
        pub fn new(config: PlatformConfig) -> Result<Self, Error> {
            Ok(Self {
                bus: format!("org.mpris.MediaPlayer2.{}", config.dbus_name),
                wake: None,
                service: None,
            })
        }

        pub fn attach<F>(&mut self, event_handler: F) -> Result<(), Error>
        where
            F: Fn(MediaControlEvent) + Send + 'static,
        {
            self.detach();
            let mut channel = Channel::get_private(BusType::Session)?;
            channel.set_watch_enabled(true);
            let conn = Connection::from(channel);
            if conn.request_name(&self.bus, false, true, true)? != PrimaryOwner {
                let name = format!("{}.instance{}", self.bus, std::process::id());
                conn.request_name(name, false, true, true)?;
            }
            let (events, rx) = mpsc::channel();
            let (write, read) = UnixStream::pair().map_err(io_error)?;
            write.set_nonblocking(true).map_err(io_error)?;
            read.set_nonblocking(true).map_err(io_error)?;
            let name = "mpris".to_string();
            let run = move || run_service(conn, rx, read, event_handler);
            let thread = std::thread::Builder::new()
                .name(name)
                .spawn(run)
                .map_err(io_error)?;
            self.wake = Some(write);
            self.service = Some(Service { events, thread });
            Ok(())
        }

        pub fn set_playback(&mut self, playback: MediaPlayback) -> Result<(), Error> {
            self.send(Internal::Playback(playback))
        }

        pub fn set_metadata(&mut self, metadata: MediaMetadata) -> Result<(), Error> {
            self.send(Internal::Metadata(metadata.into()))
        }

        pub fn set_clock(&mut self, clock: Clock, moved: bool) -> Result<(), Error> {
            self.send(Internal::Clock(clock, moved))
        }

        pub fn set_controls(&mut self, volume: f64, can: [bool; 3]) -> Result<(), Error> {
            self.send(Internal::Controls(volume, can))
        }

        fn send(&mut self, event: Internal) -> Result<(), Error> {
            let service = self
                .service
                .as_ref()
                .ok_or_else(|| Error::new_failed("The media controls are not attached"))?;
            service
                .events
                .send(event)
                .map_err(|_| Error::new_failed("The media controls stopped"))?;
            match self.wake.as_mut().map(|w| w.write(&[1])) {
                Some(Ok(_)) => Ok(()),
                Some(Err(e)) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(()),
                Some(Err(e)) => Err(io_error(e)),
                None => Err(Error::new_failed("The media controls are not attached")),
            }
        }

        fn detach(&mut self) {
            if let Some(service) = self.service.take() {
                drop(service.events.send(Internal::Kill));
                if let Some(wake) = &mut self.wake {
                    drop(wake.write(&[1]));
                }
                drop(service.thread.join());
            }
        }
    }

    impl Drop for MediaControls {
        fn drop(&mut self) {
            self.detach();
        }
    }

    fn io_error(e: std::io::Error) -> Error {
        Error::new_failed(&e.to_string())
    }

    fn metadata_dict(m: &OwnedMetadata) -> HashMap<String, Variant<Box<dyn RefArg>>> {
        let mut out = HashMap::<String, Variant<Box<dyn RefArg>>>::new();
        let mut insert = |key: &str, value| {
            out.insert(key.to_owned(), Variant(value));
        };
        insert("mpris:trackid", Box::new(m.id.clone()));
        if let Some(value) = m.duration {
            insert("mpris:length", Box::new(value));
        }
        if let Some(value) = &m.cover_url {
            insert("mpris:artUrl", Box::new(value.clone()));
        }
        if let Some(value) = &m.title {
            insert("xesam:title", Box::new(value.clone()));
        }
        if let Some(value) = &m.artist {
            insert("xesam:artist", Box::new(vec![value.clone()]));
        }
        if let Some(value) = &m.album {
            insert("xesam:album", Box::new(value.clone()));
        }
        out
    }

    fn position(state: &State) -> i64 {
        Duration::from_secs_f32((state.clock)().max(0.0)).as_micros() as i64
    }

    fn drain(
        rx: &mpsc::Receiver<Internal>,
        state: &Arc<Mutex<State>>,
        conn: &Connection,
    ) -> Result<bool, Error> {
        let mut changed = HashMap::<_, Variant<Box<dyn RefArg>>>::new();
        let (mut kill, mut seeked) = (false, false);
        while let Ok(event) = rx.try_recv() {
            let mut state = state.lock().expect("media state");
            match event {
                Internal::Metadata(metadata) => {
                    state.metadata = metadata;
                    changed.insert(
                        "Metadata".to_owned(),
                        Variant(metadata_dict(&state.metadata).box_clone()),
                    );
                }
                Internal::Playback(playback) => {
                    state.playback = playback;
                    let status = match state.playback {
                        MediaPlayback::Playing { .. } => "Playing",
                        MediaPlayback::Paused { .. } => "Paused",
                        MediaPlayback::Stopped => "Stopped",
                    };
                    changed.insert(
                        "PlaybackStatus".to_owned(),
                        Variant(Box::new(status.to_owned())),
                    );
                }
                Internal::Clock(clock, moved) => {
                    state.clock = clock;
                    seeked |= moved;
                }
                Internal::Controls(volume, can) => {
                    if state.volume != volume {
                        changed.insert("Volume".to_owned(), Variant(Box::new(volume)));
                    }
                    for (name, i) in CAN.into_iter().filter(|&(_, i)| state.can[i] != can[i]) {
                        changed.insert(name.to_owned(), Variant(Box::new(can[i])));
                    }
                    (state.volume, state.can) = (volume, can);
                }
                Internal::Kill => kill = true,
            }
        }
        let path = dbus::Path::from("/org/mpris/MediaPlayer2");
        let fail = |()| Error::new_failed("Could not send the media properties");
        if !changed.is_empty() {
            let signal = PropertiesPropertiesChanged {
                interface_name: "org.mpris.MediaPlayer2.Player".into(),
                changed_properties: changed,
                invalidated_properties: Vec::new(),
            };
            conn.send(signal.to_emit_message(&path)).map_err(fail)?;
        }
        if seeked {
            let at = position(&state.lock().expect("media state"));
            let player = "org.mpris.MediaPlayer2.Player".into();
            let signal = dbus::Message::signal(&path, &player, &"Seeked".into()).append1(at);
            conn.send(signal).map_err(fail)?;
        }
        Ok(kill)
    }

    fn run_service<F>(
        conn: Connection,
        rx: mpsc::Receiver<Internal>,
        mut wake: UnixStream,
        event_handler: F,
    ) -> Result<(), Error>
    where
        F: Fn(MediaControlEvent) + Send + 'static,
    {
        let state = Arc::new(Mutex::new(State::default()));
        let handler = Arc::new(Mutex::new(event_handler));
        let mut cr = register(&state, &handler);
        conn.start_receive(
            dbus::message::MatchRule::new_method_call(),
            Box::new(move |msg, conn| {
                let _ = cr.handle_message(msg, conn);
                true
            }),
        );
        loop {
            while conn.process(Duration::ZERO)? {}
            if drain(&rx, &state, &conn)? {
                return Ok(());
            }
            let watch = conn.channel().watch();
            let mut fds = [
                libc::pollfd {
                    fd: wake.as_raw_fd(),
                    events: libc::POLLIN | libc::POLLERR | libc::POLLHUP,
                    revents: 0,
                },
                libc::pollfd {
                    fd: watch.fd,
                    events: libc::POLLERR
                        | libc::POLLHUP
                        | if watch.read { libc::POLLIN } else { 0 }
                        | if watch.write { libc::POLLOUT } else { 0 },
                    revents: 0,
                },
            ];
            let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
            if ready < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(io_error(e));
            }
            if fds[0].revents != 0 {
                let mut buf = [0; 64];
                loop {
                    match wake.read(&mut buf) {
                        Ok(0) => break,
                        Ok(_) => continue,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) => return Err(io_error(e)),
                    }
                }
            }
            if fds[1].revents != 0 {
                conn.channel()
                    .read_write(Some(Duration::ZERO))
                    .map_err(|()| Error::new_failed("The D-Bus connection closed"))?;
            }
        }
    }

    fn method<F>(
        b: &mut IfaceBuilder<()>,
        handler: &Arc<Mutex<F>>,
        name: &'static str,
        event: MediaControlEvent,
    ) where
        F: Fn(MediaControlEvent) + Send + 'static,
    {
        let handler = handler.clone();
        b.method(name, (), (), move |_, _, _: ()| {
            (handler.lock().expect("media handler"))(event.clone());
            Ok(())
        });
    }

    fn register<F>(state: &Arc<Mutex<State>>, handler: &Arc<Mutex<F>>) -> Crossroads
    where
        F: Fn(MediaControlEvent) + Send + 'static,
    {
        let mut cr = Crossroads::new();
        let root = cr.register("org.mpris.MediaPlayer2", |b| {
            b.property("Identity").get(|_, _| Ok("navify".to_owned()));
            b.property("CanQuit").get(|_, _| Ok(true));
            b.property("CanRaise").get(|_, _| Ok(true));
            b.property("HasTracklist").get(|_, _| Ok(false));
            b.property("SupportedUriSchemes")
                .get(|_, _| Ok(Vec::<String>::new()));
            b.property("SupportedMimeTypes")
                .get(|_, _| Ok(Vec::<String>::new()));
            method(b, handler, "Raise", MediaControlEvent::Raise);
            method(b, handler, "Quit", MediaControlEvent::Quit);
        });
        let player = cr.register("org.mpris.MediaPlayer2.Player", |b| {
            method(b, handler, "Next", MediaControlEvent::Next);
            method(b, handler, "Previous", MediaControlEvent::Previous);
            method(b, handler, "Pause", MediaControlEvent::Pause);
            method(b, handler, "PlayPause", MediaControlEvent::Toggle);
            method(b, handler, "Stop", MediaControlEvent::Stop);
            method(b, handler, "Play", MediaControlEvent::Play);
            b.signal::<(i64,), _>("Seeked", ("Position",));
            b.method("Seek", ("Offset",), (), {
                let handler = handler.clone();
                move |_, _, (offset,): (i64,)| {
                    let direction = if offset > 0 {
                        SeekDirection::Forward
                    } else {
                        SeekDirection::Backward
                    };
                    (handler.lock().expect("media handler"))(MediaControlEvent::SeekBy(
                        direction,
                        Duration::from_micros(offset.unsigned_abs()),
                    ));
                    Ok(())
                }
            });
            b.method("SetPosition", ("TrackId", "Position"), (), {
                let handler = handler.clone();
                let state = state.clone();
                move |_, _, (track, at): (dbus::Path, i64)| {
                    let metadata = &state.lock().expect("media state").metadata;
                    let end = metadata.duration.unwrap_or(i64::MAX);
                    if track == metadata.id && (0..=end).contains(&at) {
                        (handler.lock().expect("media handler"))(MediaControlEvent::SetPosition(
                            MediaPosition(Duration::from_micros(at as u64)),
                        ));
                    }
                    Ok(())
                }
            });
            b.method("OpenUri", ("Uri",), (), {
                let handler = handler.clone();
                move |_, _, (uri,): (String,)| {
                    (handler.lock().expect("media handler"))(MediaControlEvent::OpenUri(uri));
                    Ok(())
                }
            });
            for (name, value) in [("Rate", 1.0), ("MinimumRate", 1.0), ("MaximumRate", 1.0)] {
                b.property(name).get(move |_, _| Ok(value));
            }
            b.property("CanControl").get(|_, _| Ok(true));
            for (name, i) in CAN {
                let state = state.clone();
                b.property(name)
                    .get(move |_, _| Ok(state.lock().expect("media state").can[i]))
                    .emits_changed_true();
            }
            b.property("PlaybackStatus")
                .get({
                    let state = state.clone();
                    move |_, _| {
                        Ok(match state.lock().expect("media state").playback {
                            MediaPlayback::Playing { .. } => "Playing".to_owned(),
                            MediaPlayback::Paused { .. } => "Paused".to_owned(),
                            MediaPlayback::Stopped => "Stopped".to_owned(),
                        })
                    }
                })
                .emits_changed_true();
            b.property("Metadata")
                .get({
                    let state = state.clone();
                    move |_, _| Ok(metadata_dict(&state.lock().expect("media state").metadata))
                })
                .emits_changed_true();
            b.property("Volume")
                .get({
                    let state = state.clone();
                    move |_, _| Ok(state.lock().expect("media state").volume)
                })
                .set({
                    let handler = handler.clone();
                    move |_, _, volume: f64| {
                        (handler.lock().expect("media handler"))(MediaControlEvent::SetVolume(
                            volume,
                        ));
                        Ok(None)
                    }
                })
                .emits_changed_true();
            b.property("Position")
                .get({
                    let state = state.clone();
                    move |_, _| Ok(position(&state.lock().expect("media state")))
                })
                .emits_changed_false();
        });
        cr.insert("/org/mpris/MediaPlayer2", &[root, player], ());
        cr
    }
}
