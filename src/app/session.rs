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
pub(super) struct Renewal(pub(super) Vec<String>, pub(super) Option<Instant>);

pub(super) trait Reply<T>: Future<Output = anyhow::Result<T>> + Send + 'static {}
impl<T, F: Future<Output = anyhow::Result<T>> + Send + 'static> Reply<T> for F {}

pub(super) fn error_kind(e: &anyhow::Error) -> Option<std::io::ErrorKind> {
    e.downcast_ref::<std::io::Error>().map(std::io::Error::kind)
}

pub(super) fn is_expired(e: &anyhow::Error) -> bool {
    error_kind(e) == Some(std::io::ErrorKind::PermissionDenied)
}

pub(super) fn reply(
    current: impl FnOnce(&Session) -> bool + Send + 'static,
    done: impl FnOnce(&mut App) -> Effect + Send + 'static,
) -> Message {
    let reply = Mutex::new(Some((current, done)));
    task(move |a| {
        let (current, done) = reply.lock().expect("server reply").take()?;
        a.session.as_ref().filter(|s| current(s))?;
        done(a)
    })
}

static LOGINS: AtomicU32 = AtomicU32::new(0);

pub(super) fn login(url: String, user: String, pass: String) -> Task<Message> {
    let turn = LOGINS.fetch_add(1, Relaxed) + 1;
    let login = async move { (Session::login(&url, &user, &pass).await, pass) };
    Task::perform(login, move |(result, pass)| {
        let result = result.map_err(|e| e.to_string());
        task(move |a| {
            (a.login.busy && turn == LOGINS.load(Relaxed)).then_some(())?;
            let mut s = match result.clone() {
                Ok(s) => s,
                Err(e) => {
                    (a.login.busy, a.login.error) = (false, e);
                    return None;
                }
            };
            let srv = &mut s.server;
            let same = |o: &&Server| o.url == srv.url && o.user.eq_ignore_ascii_case(&srv.user);
            let old = a.cfg.servers.iter().find(same);
            if let Some(old) = old {
                srv.id.clone_from(&old.id);
            }
            let (id, pass) = (s.server.id.clone(), pass.clone());
            let password = match (take(&mut a.login).remember, old.is_some()) {
                (true, _) => Some(blocking("", move || config::remember(&id, &pass))),
                (false, true) => Some(blocking("", move || config::forget(&id))),
                (false, false) => None,
            };
            let reset = a.session.is_some().then(|| a.reset()).flatten();
            a.cfg.servers.retain(|old| old.id != s.server.id);
            a.cfg.servers.push(s.server.clone());
            a.cfg.active = Some(s.server.id.clone());
            a.session = Some(s);
            batch![reset, a.persist(), a.open_session(), password]
        })
    })
}

impl App {
    pub(crate) fn native(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.server.native)
    }

    pub(super) fn perform<T: Send + 'static>(
        &self,
        load: impl Future<Output = T> + Send + 'static,
        done: impl FnOnce(&mut App, T) -> Effect + Send + 'static,
    ) -> Effect {
        let current = self.session.as_ref()?.guard();
        let finish = move |r| reply(current, move |a| done(a, r));
        Some(Task::perform(load, finish))
    }

    pub(super) fn ask<T: Send + 'static, F: Future<Output = T> + Send + 'static>(
        &self,
        send: impl FnOnce(Session) -> F,
        done: impl FnOnce(&mut App, T) -> Effect + Send + 'static,
    ) -> Effect {
        self.perform(send(self.session.clone()?), done)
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
                let expired = is_expired(&e).then(|| a.renew_session(a.key_of(&a.route), sent));
                batch![a.toast(&format!("{fail} {e:#}")), expired.flatten()]
            }
        })
    }

    pub(crate) fn submit_login(&mut self) -> Effect {
        let l = &mut self.login;
        (!l.busy).then_some(())?;
        if let Some(i) = [&l.url, &l.user].iter().position(|v| v.trim().is_empty()) {
            l.error = ["Enter the server address.", "Enter the username."][i].into();
            return Some(op::focus(format!("login{i}")));
        }
        (l.busy, l.error) = (true, String::new());
        Some(login(l.url.clone(), l.user.clone(), l.pass.clone()))
    }

    pub(super) fn open_session(&mut self) -> Effect {
        self.history = History::new("home");
        let warm = self.pages.cache.contains_key("home") && self.pages.cache.contains_key("lib");
        if let Some(s) = self.session.as_ref().filter(|_| warm) {
            let sync = reply(s.guard(), |a| {
                let index = a.load_index();
                batch![a.request_all(a.page_keys()), a.restore(), index]
            });
            return Some(later(0.09, sync));
        }
        let index = self.load_index();
        batch![self.show(), self.restore(), index]
    }

    pub(crate) fn log_out(&mut self) -> Effect {
        let active = self.cfg.active.take().map(|id| self.drop_server(id));
        let reset = self.reset();
        self.session = None;
        batch![reset, self.persist(), self.nav("login".into()), active]
    }

    pub(crate) fn use_server(&mut self, id: String) -> Effect {
        let at = self.cfg.servers.iter().position(|s| s.id == id)?;
        self.cfg.active = Some(id);
        let saved = self.persist();
        let (server, reset) = (self.cfg.servers[at].clone(), self.reset());
        (self.session, self.login) = (Some(Session::new(server)), Login::default());
        batch![reset, saved, self.open_session()]
    }

    pub(crate) fn drop_server(&mut self, id: String) -> Task<Message> {
        self.cfg.servers.retain(|s| s.id != id);
        blocking("", move || config::forget(&id))
    }

    pub(super) fn renew_session(&mut self, key: String, sent: Instant) -> Effect {
        let keep = |p: &String| p.rsplit_once('#').map(|x| x.0) != Some(key.as_str());
        self.pages.pending.retain(keep);
        let s = self.session.as_ref()?;
        if !s.server.native || self.renewal.1.is_some_and(|t| t > sent) {
            return self.refetch(&key);
        }
        self.renewal.0.push(key);
        (self.renewal.0.len() == 1).then_some(())?;
        let (s, wait) = (
            s.clone(),
            self.renewal.1.is_some_and(|t| t.elapsed() <= STALE),
        );
        let login = async move {
            anyhow::ensure!(!wait, "The server refused the new session.");
            let id = s.server.id.clone();
            match off(move || config::recall(&id)).await? {
                Some(pass) => Ok(Some(s.native_login(&pass).await?.unwrap_or(Server {
                    native: false,
                    ..s.server
                }))),
                None => Ok(None),
            }
        };
        self.perform(login, move |a, session: anyhow::Result<Option<Server>>| {
            let keys = take(&mut a.renewal.0);
            let failed = session.as_ref().err().and_then(error_kind);
            let s = a.session.as_mut().expect("a session");
            let error = match session {
                Ok(Some(new)) => {
                    s.renew(new);
                    a.renewal.1 = Some(Instant::now());
                    None
                }
                Ok(None) => {
                    Some("The server session expired. Log in again to use all functions.".into())
                }
                Err(e) => Some(format!("Could not log in again. {e:#}")),
            };
            s.server.native &= error.is_none();
            keys.iter().for_each(|key| a.pages.mark_stale(key));
            let pages = a.request_all(keys);
            if failed == Some(std::io::ErrorKind::NotConnected) {
                a.session.as_mut().expect("a session").server.native = true;
                a.index_due = Some(Instant::now() + STALE);
            }
            batch![pages, error.map(|e| a.toast(&e)), a.persist()]
        })
    }

    pub(super) fn reset(&mut self) -> Effect {
        let (save, halt) = (self.save_queue(), self.halt());
        self.window.size.take_if(|_| self.full);
        let window = self.window.id.filter(|_| self.full);
        let unfull = window.map(|id| window::set_mode(id, window::Mode::Windowed));
        self.reset_queue();
        self.covers.visible.lock().expect("cover set").clear();
        (self.lyrics.status, self.lyrics.head, self.lyrics.done) = Default::default();
        macro_rules! clear {
            ($($field:ident),+) => { $(self.$field = Default::default();)+ };
        }
        clear! {
            recent, sleep, listening, edits, pages, warm, covers, catalog, index_due, prefetch,
            renewal, route, history, scrolls, panel, full, search, selection, hover, menu, modal,
            held_message, recording, form, artist, lib_filter, playlist_sort, playlist_view,
            recent_tab, track_drag
        };
        self.saving.cancel();
        self.replace_play();
        batch![save, halt, unfull, self.lib_top()]
    }
}
