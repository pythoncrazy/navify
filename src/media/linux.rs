use std::io::{self, ErrorKind::Interrupted, ErrorKind::WouldBlock, Write};
use std::os::unix::{io::AsRawFd, net::UnixStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use dbus::arg::{PropMap, Variant, prop_cast};
use dbus::blocking::Connection;
use dbus::blocking::stdintf::org_freedesktop_dbus::RequestNameReply::PrimaryOwner;
use dbus::channel::{BusType, Channel, Sender};
use dbus_crossroads::{Crossroads, IfaceBuilder};

use super::{Clock, Meta, Playback, Tx, duration, err, seek_by, set_playing};
use crate::api::Song;
use crate::app::{App, Message, task};
use crate::power::{serve_crossroads, str_props, val};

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
    stopped: bool,
    stop: bool,
    failed: bool,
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
            stopped: false,
            stop: false,
            failed: false,
        }));
        let shared = state.clone();
        let thread = std::thread::Builder::new()
            .name("mpris".into())
            .spawn(move || {
                let connect = || -> Result<Connection, String> {
                    let mut ch = Channel::get_private(BusType::Session).map_err(err)?;
                    ch.set_watch_enabled(true);
                    let conn = Connection::from(ch);
                    let claim =
                        |name: &str| conn.request_name(name, false, true, true).map_err(err);
                    if claim(BUS_NAME)? != PrimaryOwner {
                        claim(&format!("{BUS_NAME}.instance{}", std::process::id()))?;
                    }
                    Ok(conn)
                };
                match connect() {
                    Ok(conn) if !lock(&shared).stop => run_service(&conn, &shared, woken),
                    Ok(_) => None,
                    Err(e) => {
                        let mut s = lock(&shared);
                        s.failed = true;
                        let tx = s.tx.clone();
                        drop(s);
                        let note = format!("Media controls are not available. {e}");
                        drop(tx.send(task(move |a| {
                            a.clear_media();
                            Some(a.toast(&note))
                        })));
                        None
                    }
                }
            })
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
            return match lock(&self.1).failed {
                true => Ok(()),
                false => Err("The media controls stopped.".into()),
            };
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
            s.stopped &= playing == Some(false);
            let status = match playing {
                Some(true) => "Playing",
                Some(false) if !s.stopped => "Paused",
                _ => "Stopped",
            };
            if std::mem::replace(&mut s.status, status) != status {
                put("PlaybackStatus", val(status.to_owned()));
            }
            (s.clock, s.seeked) = (clock, s.seeked | (moved && status != "Stopped"));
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
    serve_crossroads(conn, register(state.clone()));
    loop {
        while conn.process(Duration::ZERO).ok()? {}
        {
            let mut s = lock(state);
            if !s.changed.is_empty() {
                let msg = sig("org.freedesktop.DBus.Properties", "PropertiesChanged");
                let msg = msg.append3(PLAYER, std::mem::take(&mut s.changed), Vec::<String>::new());
                conn.send(msg).ok()?;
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
            b.method(name, (), (), move |_, s, _: ()| {
                drop(lock(s).tx.send(msg.clone()));
                Ok(())
            });
        }
    }
    let mut cr = Crossroads::new();
    let root = cr.register("org.mpris.MediaPlayer2", |b| {
        str_props(b, &[("Identity", "Navify"), ("DesktopEntry", "navify")]);
        b.property("HasTracklist").get(|_, _| Ok(false));
        b.property("CanQuit").get(|_, _| Ok(true));
        b.property("CanRaise").get(|_, _| Ok(true));
        for k in ["SupportedUriSchemes", "SupportedMimeTypes"] {
            b.property(k).get(|_, _| Ok(Vec::<String>::new()));
        }
        add(
            b,
            [("Raise", task(App::show_window)), ("Quit", task(App::quit))],
        );
    });
    let player = cr.register(PLAYER, |b| {
        let cmds = crate::theme::pairs! {
            "Next" => Next(true), "Previous" => Prev, "Pause" => set_playing(false),
            "PlayPause" => Toggle, "Play" => set_playing(true)
        };
        add(b, cmds);
        b.method("Stop", (), (), |_, s, _: ()| {
            let mut s = lock(s);
            (s.stopped, s.clock) = (true, Box::new(|| 0.0));
            if std::mem::replace(&mut s.status, "Stopped") != "Stopped" {
                s.changed
                    .insert("PlaybackStatus".into(), val("Stopped".to_owned()));
            }
            let stop = task(|a| {
                let pause = a.playing.then(|| a.handle(Toggle)).flatten();
                let zero = (a.pos() > 0.0).then(|| a.seek(0.0)).flatten();
                Some(iced::Task::batch(pause.into_iter().chain(zero)))
            });
            drop(s.tx.send(stop));
            Ok(())
        });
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
                drop(s.tx.send(task(move |a| a.seek((at as f64 * 1e-6) as f32))));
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
