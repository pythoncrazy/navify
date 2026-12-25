use std::io::{self, ErrorKind::Interrupted, ErrorKind::WouldBlock, Write};
use std::os::unix::{io::AsRawFd, net::UnixStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use dbus::arg::{PropMap, RefArg, Variant, prop_cast};
use dbus::blocking::Connection;
use dbus::blocking::stdintf::org_freedesktop_dbus::RequestNameReply::PrimaryOwner;
use dbus::channel::{BusType, Channel, MatchingReceiver, Sender};
use dbus::message::MatchRule;
use dbus_crossroads::{Crossroads, IfaceBuilder};

use super::{Clock, Meta, Playback, Tx, duration, err, seek_by, set_playing};
use crate::{api::Song, app::Message, theme::either};

const BUS_NAME: &str = "org.mpris.MediaPlayer2.navify";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const CAN: [(&str, usize); 5] = crate::theme::pairs! {
    "CanPlay" => 0, "CanPause" => 0, "CanGoPrevious" => 3, "CanSeek" => 1, "CanGoNext" => 2
};

pub struct MediaControls(UnixStream, Shared, Option<JoinHandle<Option<()>>>);

type Shared = Arc<Mutex<State>>;

struct State {
    tx: Tx,
    metadata: PropMap,
    status: &'static str,
    clock: Clock,
    controls: (f64, [bool; 4]),
    changed: PropMap,
    seeked: bool,
    stop: bool,
}

fn val(v: impl RefArg + 'static) -> Variant<Box<dyn RefArg>> {
    Variant(Box::new(v) as _)
}

fn clone_map(m: &PropMap) -> PropMap {
    PropMap::from_iter(m.iter().map(|(k, v)| (k.clone(), Variant(v.0.box_clone()))))
}

fn properties(song: Option<&Song>, art: Option<&str>) -> PropMap {
    let hex = |id: &str| id.bytes().map(|b| format!("{b:02x}")).collect::<String>();
    let track = match song.map(|s| &*s.id).filter(|id| !id.is_empty()) {
        Some(id) => dbus::Path::from(format!("/org/navify/track/{}", hex(id))),
        None => "/org/mpris/MediaPlayer2/TrackList/NoTrack".into(),
    };
    let len = duration(song).map(|d| val(d.as_micros().min(i64::MAX as u128) as i64));
    let artist = |s: &Song| Vec::from_iter((!s.artist.is_empty()).then(|| s.artist.to_string()));
    [
        ("mpris:trackid", Some(val(track))),
        ("mpris:length", len),
        ("mpris:artUrl", art.map(|s| val(s.to_owned()))),
        ("xesam:title", song.map(|s| val(s.title.to_string()))),
        ("xesam:album", song.map(|s| val(s.album.to_string()))),
        ("xesam:artist", song.map(|s| val(artist(s)))),
    ]
    .into_iter()
    .filter_map(|(k, v)| Some((k.into(), v?)))
    .collect()
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().expect("media state")
}

impl MediaControls {
    pub fn spawn(_hwnd: isize, tx: Tx) -> Result<Self, String> {
        Self::serve(Channel::get_private(BusType::Session).map_err(err)?, tx)
    }

    pub(crate) fn serve(mut ch: Channel, tx: Tx) -> Result<Self, String> {
        ch.set_watch_enabled(true);
        let conn = Connection::from(ch);
        let claim = |name: &str| conn.request_name(name, false, true, true).map_err(err);
        if claim(BUS_NAME)? != PrimaryOwner {
            claim(&format!("{BUS_NAME}.instance{}", std::process::id()))?;
        }
        let (wake, woken) = UnixStream::pair().map_err(err)?;
        for s in [&wake, &woken] {
            s.set_nonblocking(true).map_err(err)?;
        }
        let state = Arc::new(Mutex::new(State {
            tx,
            metadata: properties(None, None),
            status: "Stopped",
            clock: Box::new(|| 0.0),
            controls: (1.0, [false; 4]),
            changed: PropMap::new(),
            seeked: false,
            stop: false,
        }));
        let shared = state.clone();
        let thread = std::thread::Builder::new()
            .name("mpris".into())
            .spawn(move || run_service(&conn, &shared, woken))
            .map_err(err)?;
        Ok(Self(wake, state, Some(thread)))
    }

    pub fn stopped(&self) -> bool {
        self.2.as_ref().is_none_or(JoinHandle::is_finished)
    }

    pub fn update(
        &mut self,
        meta: Option<Meta<'_>>,
        playback: Option<Playback>,
        controls: (f64, [bool; 4]),
    ) -> Result<(), String> {
        if self.stopped() {
            return Err("The media controls stopped.".into());
        }
        let mut guard = lock(&self.1);
        let s = &mut *guard;
        let mut put = |k: &str, v| drop(s.changed.insert(k.into(), v));
        if s.controls.0 != controls.0 {
            put("Volume", val(controls.0));
        }
        for (name, i) in CAN {
            if s.controls.1[i] != controls.1[i] {
                put(name, val(controls.1[i]));
            }
        }
        s.controls = controls;
        if let Some((song, art)) = meta {
            s.metadata = properties(song, art);
            put("Metadata", val(clone_map(&s.metadata)));
        }
        if let Some((playing, clock, moved)) = playback {
            let status = playing.map_or("Stopped", |on| either(on, "Playing", "Paused"));
            if s.status != status {
                s.status = status;
                put("PlaybackStatus", val(status.to_owned()));
            }
            (s.clock, s.seeked) = (clock, s.seeked | moved);
        }
        drop(guard);
        match self.0.write(&[1]) {
            Err(e) if e.kind() != WouldBlock => Err(err(e)),
            _ => Ok(()),
        }
    }
}

impl Drop for MediaControls {
    fn drop(&mut self) {
        lock(&self.1).stop = true;
        let _ = self.0.write(&[1]);
        let _ = self.2.take().map(JoinHandle::join);
    }
}

fn run_service(conn: &Connection, state: &Shared, mut woken: UnixStream) -> Option<()> {
    let path = PATH.into();
    let sig = |i: &str, m: &str| dbus::Message::signal(&path, &i.into(), &m.into());
    let mut cr = register(state.clone());
    let dispatch = move |msg, conn: &Connection| {
        let _ = cr.handle_message(msg, conn);
        true
    };
    conn.start_receive(MatchRule::new_method_call(), Box::new(dispatch));
    loop {
        while conn.process(Duration::ZERO).ok()? {}
        {
            let mut s = lock(state);
            if !s.changed.is_empty() {
                let msg = sig("org.freedesktop.DBus.Properties", "PropertiesChanged");
                let changed = std::mem::take(&mut s.changed);
                conn.send(msg.append3(PLAYER, changed, Vec::<String>::new()))
                    .ok()?;
            }
            if std::mem::take(&mut s.seeked) {
                let pos = (f64::from((s.clock)()) * 1e6).max(0.0) as i64;
                conn.send(sig(PLAYER, "Seeked").append1(pos)).ok()?;
            }
            (!s.stop).then_some(())?;
        }
        let w = conn.channel().watch();
        let ev = (i16::from(w.read) * libc::POLLIN) | (i16::from(w.write) * libc::POLLOUT);
        let fd = |fd, events| libc::pollfd {
            fd,
            events,
            revents: 0,
        };
        let mut fds = [fd(woken.as_raw_fd(), libc::POLLIN), fd(w.fd, ev)];
        if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } < 0 {
            (io::Error::last_os_error().kind() == Interrupted).then_some(())?;
        }
        if fds[0].revents != 0 {
            let drained = io::copy(&mut woken, &mut io::sink());
            (!drained.is_err_and(|e| e.kind() != WouldBlock)).then_some(())?;
        }
        if fds[1].revents != 0 {
            conn.channel().read_write(Some(Duration::ZERO)).ok()?;
        }
    }
}

fn register(state: Shared) -> Crossroads {
    use Message::*;
    fn add<const N: usize>(b: &mut IfaceBuilder<Shared>, methods: [(&'static str, Message); N]) {
        for (name, msg) in methods {
            b.method(name, (), (), move |_, state, _: ()| {
                drop(lock(state).tx.send(msg.clone()));
                Ok(())
            });
        }
    }
    let mut cr = Crossroads::new();
    let root = cr.register("org.mpris.MediaPlayer2", |b| {
        for (k, v) in [("Identity", "Navify"), ("DesktopEntry", "navify")] {
            b.property(k).get(move |_, _| Ok(v.to_owned()));
        }
        b.property("HasTracklist").get(|_, _| Ok(false));
        b.property("CanQuit").get(|_, _| Ok(true));
        b.property("CanRaise").get(|_, _| Ok(true));
        for k in ["SupportedUriSchemes", "SupportedMimeTypes"] {
            b.property(k).get(|_, _| Ok(Vec::<String>::new()));
        }
        add(b, [("Raise", ShowWindow), ("Quit", Close)]);
    });
    let player = cr.register(PLAYER, |b| {
        add(
            b,
            [
                ("Next", Next(true)),
                ("Previous", Prev),
                ("Pause", set_playing(false)),
                ("PlayPause", Toggle),
                ("Stop", set_playing(false)),
                ("Play", set_playing(true)),
            ],
        );
        b.signal::<(i64,), _>("Seeked", ("Position",));
        b.method("Seek", ("Offset",), (), |_, s, (off,): (i64,)| {
            if off != 0 {
                drop(lock(s).tx.send(seek_by((off as f64 * 1e-6) as f32)));
            }
            Ok(())
        });
        let set_pos = |_: &mut _, s: &mut Shared, (t, at): (dbus::Path, i64)| {
            let s = lock(s);
            let end = *prop_cast(&s.metadata, "mpris:length").unwrap_or(&i64::MAX);
            if prop_cast(&s.metadata, "mpris:trackid") == Some(&t) && (0..=end).contains(&at) {
                drop(s.tx.send(Seek((at as f64 * 1e-6) as f32)));
            }
            Ok(())
        };
        b.method("SetPosition", ("TrackId", "Position"), (), set_pos);
        b.method("OpenUri", ("Uri",), (), |_, _, _: (String,)| Ok(()));
        for k in ["Rate", "MinimumRate", "MaximumRate"] {
            b.property(k).get(|_, _| Ok(1.0));
        }
        b.property("CanControl").get(|_, _| Ok(true));
        for (k, i) in CAN {
            let p = b.property(k).emits_changed_true();
            p.get(move |_, s| Ok(lock(s).controls.1[i]));
        }
        let p = b.property("PlaybackStatus").emits_changed_true();
        p.get(|_, s| Ok(lock(s).status.to_owned()));
        let p = b.property("Metadata").emits_changed_true();
        p.get(|_, s| Ok(clone_map(&lock(s).metadata)));
        let p = b.property("Volume").get(|_, s| Ok(lock(s).controls.0));
        p.emits_changed_true().set(|_, s, v| {
            if v.is_finite() {
                drop(lock(s).tx.send(Volume(v.clamp(0.0, 1.0) as f32)));
            }
            Ok(None)
        });
        let p = b.property("Position").emits_changed_false();
        p.get(|_, s| Ok((f64::from((lock(s).clock)()) * 1e6).max(0.0) as i64));
    });
    cr.insert(PATH, &[root, player], state);
    cr
}

#[cfg(test)]
mod tests;
