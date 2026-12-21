use super::*;
use crate::api::Server;

#[derive(Default)]
pub struct Login {
    pub url: String,
    pub user: String,
    pub pass: String,
    pub remember: bool,
    pub busy: bool,
    pub error: String,
}

#[derive(Default)]
pub(super) struct Renewal {
    pub(super) keys: Vec<String>,
    pub(super) last: Option<Instant>,
}

pub(super) trait Reply<T>: Future<Output = anyhow::Result<T>> + Send + 'static {}
impl<T, F: Future<Output = anyhow::Result<T>> + Send + 'static> Reply<T> for F {}

pub(super) fn is_expired(e: &anyhow::Error) -> bool {
    e.downcast_ref::<std::io::Error>()
        .is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
}

pub(super) fn reply(s: Session, done: impl FnOnce(&mut App) -> Effect + Send + 'static) -> Message {
    let done = Mutex::new(Some(done));
    task(move |a| {
        let done = done.lock().expect("server reply").take();
        let current = a.session.as_ref().is_some_and(|session| session.same(&s));
        done.filter(|_| current)?(a)
    })
}

static LOGINS: AtomicU32 = AtomicU32::new(0);

pub(super) fn login(url: String, user: String, pass: String) -> Task<Message> {
    let turn = LOGINS.fetch_add(1, Relaxed) + 1;
    let login = async move { (Session::login(&url, &user, &pass).await, pass) };
    Task::perform(login, move |(result, pass)| {
        let result = result.map_err(|e| e.to_string());
        task(move |a| a.logged_in(turn, pass.clone(), result.clone()))
    })
}

impl App {
    pub(super) fn ask<T: Send + 'static, F: Future<Output = T> + Send + 'static>(
        &self,
        send: impl FnOnce(Session) -> F,
        done: impl FnOnce(&mut App, T) -> Effect + Send + 'static,
    ) -> Effect {
        let s = self.session.clone()?;
        let load = send(s.clone());
        Some(Task::perform(load, move |r| reply(s, move |a| done(a, r))))
    }

    pub(super) fn call<T: Send + 'static, F: Reply<T>>(
        &self,
        send: impl FnOnce(Session) -> F,
        fail: &'static str,
        done: impl FnOnce(&mut App, T) -> Effect + Send + 'static,
    ) -> Effect {
        let sent = Instant::now();
        self.ask(send, move |a, result| match result {
            Ok(value) => done(a, value),
            Err(e) => {
                let note = a.toast(&format!("{fail} {e:#}"));
                let expired = is_expired(&e).then(|| a.renew_session(a.key_of(&a.route), sent));
                batch![note, expired.flatten()]
            }
        })
    }

    pub(super) fn load_extensions(&self) -> Effect {
        let load = |s: Session| async move { s.extensions().await };
        self.ask(load, |a, extensions| {
            let server = &mut a.session.as_mut().expect("a session").server;
            server.ext = extensions.ok().filter(|ext| server.ext != *ext)?;
            a.cache.retain(|key, _| !key.starts_with("lyrics:"));
            batch![a.persist(), a.about()]
        })
    }

    pub(crate) fn submit_login(&mut self) -> Effect {
        let l = &mut self.login;
        if l.busy {
            return None;
        }
        let empty = [&l.url, &l.user].iter().position(|v| v.trim().is_empty());
        if let Some(i) = empty {
            l.error = ["Enter the server address.", "Enter the username."][i].into();
            return Some(op::focus(format!("login{i}")));
        }
        (l.busy, l.error) = (true, String::new());
        Some(login(l.url.clone(), l.user.clone(), l.pass.clone()))
    }

    fn logged_in(&mut self, turn: u32, pass: String, result: Result<Session, String>) -> Effect {
        if !self.login.busy || turn != LOGINS.load(Relaxed) {
            return None;
        }
        let mut s = match result {
            Ok(s) => s,
            Err(e) => {
                (self.login.busy, self.login.error) = (false, e);
                return None;
            }
        };
        let server = &mut s.server;
        let same =
            |old: &&Server| old.url == server.url && old.user.eq_ignore_ascii_case(&server.user);
        if let Some(old) = self.cfg.servers.iter().find(same) {
            server.id.clone_from(&old.id);
        }
        let id = s.server.id.clone();
        let password = match std::mem::take(&mut self.login).remember {
            true => blocking("", move || config::remember(&id, &pass)),
            false => blocking("", move || config::forget(&id)),
        };
        let reset = self.session.is_some().then(|| self.reset()).flatten();
        self.cfg.servers.retain(|old| old.id != s.server.id);
        self.cfg.servers.push(s.server.clone());
        self.cfg.active = Some(s.server.id.clone());
        self.session = Some(s);
        batch![reset, self.persist(), self.open_session(), password]
    }

    pub(super) fn open_session(&mut self) -> Effect {
        let index = self.load_index();
        (self.history, self.history_at) = (vec!["home".into()], 0);
        batch![self.show(), self.restore(), index]
    }

    pub(super) fn log_out(&mut self) -> Effect {
        let active = self.cfg.active.take().map(|id| self.drop_server(id));
        let reset = self.reset();
        self.session = None;
        batch![reset, self.persist(), self.nav("login".into()), active]
    }

    pub(super) fn use_server(&mut self, id: String) -> Effect {
        let at = self.cfg.servers.iter().position(|s| s.id == id)?;
        self.cfg.active = Some(id);
        let saved = self.persist();
        let server = self.cfg.servers[at].clone();
        let reset = self.reset();
        (self.session, self.login) = (Some(Session::new(server)), Login::default());
        batch![reset, saved, self.open_session()]
    }

    pub(crate) fn drop_server(&mut self, id: String) -> Task<Message> {
        self.cfg.servers.retain(|s| s.id != id);
        blocking("", move || config::forget(&id))
    }

    pub(super) fn renew_session(&mut self, key: String, sent: Instant) -> Effect {
        let page = format!("{key}#");
        self.pending.retain(|pending| !pending.starts_with(&page));
        let s = self.session.as_ref()?;
        if !s.server.native || self.renewal.last.is_some_and(|t| t > sent) {
            self.stale.insert(key.clone());
            return self.request(&key, 0);
        }
        self.renewal.keys.push(key);
        if self.renewal.keys.len() > 1 {
            return None;
        }
        let Server { id, url, user, .. } = s.server.clone();
        let wait = self.renewal.last.is_some_and(|t| t.elapsed() <= STALE);
        let login = async move {
            anyhow::ensure!(!wait, "The server refused the new session.");
            match off(move || config::recall(&id)).await? {
                Some(pass) => Session::login(&url, &user, &pass).await.map(Some),
                None => Ok(None),
            }
        };
        let done = move |a: &mut App, session: anyhow::Result<Option<Session>>| {
            let keys = std::mem::take(&mut a.renewal.keys);
            let s = a.session.as_mut().expect("a session");
            let error = match session {
                Ok(Some(new)) => {
                    s.renew(new.server);
                    a.renewal.last = Some(Instant::now());
                    None
                }
                Ok(None) => {
                    Some("The server session expired. Log in again to use all functions.".into())
                }
                Err(e) => Some(format!("Could not log in again. {e:#}")),
            };
            s.server.native &= error.is_none();
            let note = error.map(|e| a.toast(&e));
            a.stale.extend(keys.iter().cloned());
            batch![a.request_all(keys), note, a.persist()]
        };
        self.ask(|_| login, done)
    }

    fn reset(&mut self) -> Effect {
        let save = self.save_queue();
        let halt = self.halt();
        self.window.size.take_if(|_| self.full);
        let window = self.window.id.filter(|_| self.full);
        let unfull = window.map(|id| window::set_mode(id, window::Mode::Windowed));
        macro_rules! clear {
            ($($field:ident),+) => { $(self.$field = Default::default();)+ };
        }
        clear!(queue, queue_page, queue_name, queue_drag, queue_y);
        clear!(index, position, recent, sleep, plays, queue_rest, listening);
        self.shuffle = self.shuffle.as_ref().map(|_| Vec::new());
        clear!(stars, ratings, writes, busy, dirty);
        self.covers.visible.lock().expect("cover set").clear();
        clear!(cache, seeds, stale, pending, asked, outdated, covers, warm);
        clear!(catalog, index_due, prefetch, home_wait, renewal);
        (self.lyrics.status, self.lyrics.head, self.lyrics.done) = Default::default();
        clear!(sidebar, disc_order, shelf, headers);
        clear!(route, history, history_at, scrolls, panel, full);
        clear!(menu, modal, recording, hover, selection, picked);
        clear!(search_text, search_stop, quick_text, last_warning);
        clear!(playlist_search, song_finder, library_search);
        self.saving.cancel();
        self.replace_play();
        batch![save, halt, unfull, self.lib_top()]
    }
}
