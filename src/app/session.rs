use super::*;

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
    last: Option<Instant>,
}

pub(super) fn is_expired(e: &anyhow::Error) -> bool {
    e.downcast_ref::<std::io::Error>()
        .is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
}

pub(super) fn reply(
    s: Session,
    done: impl FnOnce(&mut App) -> Task<Message> + Send + 'static,
) -> Message {
    let done = Mutex::new(Some(done));
    task(move |a| {
        let done = done.lock().expect("server reply").take();
        let current = a.session.as_ref().is_some_and(|session| session.same(&s));
        match done.filter(|_| current) {
            Some(done) => done(a),
            None => Task::none(),
        }
    })
}

pub(super) fn login(url: String, user: String, pass: String) -> Task<Message> {
    let login = async move { Session::login(&url, &user, &pass).await };
    Task::perform(login, |result| {
        let result = result.map_err(|e| e.to_string());
        task(move |a| a.logged_in(result.clone()))
    })
}

impl App {
    pub(super) fn ask<T, F>(
        &self,
        send: impl FnOnce(Session) -> F,
        done: impl FnOnce(&mut App, T) -> Task<Message> + Send + 'static,
    ) -> Task<Message>
    where
        F: Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        let Some(s) = self.session.clone() else {
            return Task::none();
        };
        Task::perform(send(s.clone()), move |r| reply(s, move |a| done(a, r)))
    }

    pub(super) fn call<T, F>(
        &self,
        send: impl FnOnce(Session) -> F,
        fail: &'static str,
        done: impl FnOnce(&mut App, T) -> Task<Message> + Send + 'static,
    ) -> Task<Message>
    where
        F: Future<Output = anyhow::Result<T>> + Send + 'static,
        T: Send + 'static,
    {
        self.ask(send, move |a, result| match result {
            Ok(value) => done(a, value),
            Err(e) => {
                let note = a.toast(&format!("{fail} {e}"));
                match is_expired(&e) {
                    true => Task::batch([note, a.renew_session(a.key_of(&a.route))]),
                    false => note,
                }
            }
        })
    }

    pub(super) fn load_extensions(&self) -> Task<Message> {
        let load = |s: Session| async move { s.extensions().await };
        self.ask(load, |a, extensions| {
            let server = &mut a.session.as_mut().expect("a session").server;
            let Some(ext) = extensions.ok().filter(|ext| server.ext != *ext) else {
                return Task::none();
            };
            server.ext.clone_from(&ext);
            let saved = a.cfg.servers.iter_mut().filter(|s| s.id == server.id);
            saved.for_each(|s| s.ext.clone_from(&ext));
            a.cache.retain(|key, _| !key.starts_with("lyrics:"));
            Task::batch([a.persist(), a.about()])
        })
    }

    pub(super) fn submit_login(&mut self) -> Task<Message> {
        let l = &mut self.login;
        if l.busy {
            return Task::none();
        }
        let empty = [&l.url, &l.user].iter().position(|v| v.trim().is_empty());
        if let Some(i) = empty {
            l.error = ["Enter the server address.", "Enter the username."][i].into();
            return op::focus(format!("login{i}"));
        }
        (l.busy, l.error) = (true, String::new());
        login(l.url.clone(), l.user.clone(), l.pass.clone())
    }

    fn logged_in(&mut self, result: Result<Session, String>) -> Task<Message> {
        if !self.login.busy {
            return Task::none();
        }
        let mut s = match result {
            Ok(s) => s,
            Err(e) => {
                (self.login.busy, self.login.error) = (false, e);
                return Task::none();
            }
        };
        let saved = self.cfg.servers.iter();
        let mut same = saved.filter(|x| (&x.url, &x.user) == (&s.server.url, &s.server.user));
        if let Some(old) = same.next() {
            s.server.id.clone_from(&old.id);
        }
        let login = std::mem::take(&mut self.login);
        let id = s.server.id.clone();
        let password = match login.remember {
            true => blocking("", move || config::remember(&id, &login.pass)),
            false => forget(id),
        };
        let reset = Task::batch(self.session.is_some().then(|| self.reset()));
        self.cfg.servers.retain(|old| old.id != s.server.id);
        self.cfg.servers.push(s.server.clone());
        self.cfg.active = Some(s.server.id.clone());
        self.session = Some(s);
        self.route.clear();
        self.history.clear();
        let route = shot_key(self.shot.as_deref()).unwrap_or_else(|| "home".into());
        let saved = self.persist();
        Task::batch([reset, saved, self.open_session(route), password])
    }

    pub(super) fn open_session(&mut self, route: String) -> Task<Message> {
        let index = self.load_index();
        Task::batch([self.nav(route), self.restore(), index])
    }

    pub(super) fn log_out(&mut self) -> Task<Message> {
        let active = self.cfg.active.take();
        let active = active.map(|id| self.drop_server(id));
        let reset = self.reset();
        self.session = None;
        let tasks = [reset, self.persist(), self.nav("login".into())];
        Task::batch(tasks.into_iter().chain(active))
    }

    pub(super) fn use_server(&mut self, id: String) -> Task<Message> {
        let Some(server) = self.cfg.servers.iter().find(|s| s.id == id).cloned() else {
            return Task::none();
        };
        self.cfg.active = Some(id);
        let (saved, reset) = (self.persist(), self.reset());
        (self.session, self.login.busy) = (Some(Session::new(server)), false);
        Task::batch([reset, saved, self.open_session("home".into())])
    }

    pub(super) fn drop_server(&mut self, id: String) -> Task<Message> {
        self.cfg.servers.retain(|s| s.id != id);
        forget(id)
    }

    pub(super) fn renew_session(&mut self, key: String) -> Task<Message> {
        let page = format!("{key}#");
        self.pending.retain(|pending| !pending.starts_with(&page));
        let Some(s) = &self.session else {
            return Task::none();
        };
        self.renewal.keys.push(key);
        if self.renewal.keys.len() > 1 {
            return Task::none();
        }
        let crate::api::Server { id, url, user, .. } = s.server.clone();
        let wait = self.renewal.last.is_some_and(|t| t.elapsed() <= STALE);
        let server = id.clone();
        let login = async move {
            anyhow::ensure!(!wait, "The server refused the new session.");
            match off(move || config::recall(&server)).await? {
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
                    if let Some(saved) = a.cfg.servers.iter_mut().find(|s| s.id == id) {
                        saved.clone_from(&s.server);
                    }
                    a.renewal.last = Some(Instant::now());
                    None
                }
                Ok(None) => {
                    Some("The server session expired. Log in again to use all functions.".into())
                }
                Err(e) => Some(format!("Could not log in again. {e}")),
            };
            s.server.native &= error.is_none();
            let note = error.map(|e| a.toast(&e));
            a.stale.extend(keys.iter().cloned());
            let mut tasks: Vec<_> = keys.iter().map(|key| a.request(key, 0)).collect();
            tasks.extend(note);
            tasks.push(a.persist());
            Task::batch(tasks)
        };
        self.ask(|_| login, done)
    }

    fn reset(&mut self) -> Task<Message> {
        let save = self.save_queue();
        let halt = self.halt();
        let window = self.window.id.filter(|_| self.full);
        let unfull = window.map(|id| window::set_mode(id, window::Mode::Windowed));
        macro_rules! clear {
            ($($field:ident),+ $(,)?) => { $(self.$field = Default::default();)+ };
        }
        clear!(
            queue,
            shuffle,
            index,
            position,
            ctx,
            source,
            qmove,
            queue_y,
            recent,
            sleep,
            starred,
            other_stars,
            ratings,
            plays,
            writes,
            busy,
            dirty,
            cache,
            seeds,
            stale,
            pending,
            asked,
            catalog,
            catalog_at,
            home_wait,
            renewal,
            covers,
            sidebar,
            disc_order,
            shelf,
            headers,
            route,
            history,
            hi,
            scrolls,
            panel,
            full,
            menu,
            modal,
            recording,
            hover,
            sel,
            picked,
            search_q,
            search_stop,
            quick,
            pl_find,
            pl_more,
            lib_find,
        );
        self.warm = Warm {
            cursor: self.warm.cursor,
            ..Default::default()
        };
        self.window.full_size = None;
        self.saving.cancel();
        self.replace_play();
        Task::batch([save, halt].into_iter().chain(unfull))
    }
}

fn forget(server: String) -> Task<Message> {
    blocking("", move || config::forget(&server))
}
