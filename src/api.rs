use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Result, anyhow, ensure};
use bytes::Bytes;
pub(crate) use navify_audio::trim;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use json::{failed, rows, take};

mod covers;
mod edits;
mod json;
mod library;
mod models;
mod pool;
mod search;

pub use {
    covers::{cache_dir, cache_files, prune},
    json::parse,
    models::*,
    search::{Hay, find, fold, hay, rank},
};
pub(crate) use {pool::POOL, search::top};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Server {
    pub id: String,
    pub name: String,
    pub url: String,
    pub user: String,
    pub salt: String,
    pub token: String,
    pub jwt: String,
    pub native: bool,
    pub ext: Vec<String>,
}

#[derive(Clone)]
pub struct Session {
    pub server: Server,
    jwt: Arc<Mutex<String>>,
    http: reqwest::Client,
}

pub trait Data: DeserializeOwned + Default {}
impl<T: DeserializeOwned + Default> Data for T {}

pub(crate) fn off<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> impl Future<Output = T> + Send {
    let work = tokio::task::spawn_blocking(f);
    async {
        match work.await {
            Ok(v) => v,
            Err(e) if e.is_cancelled() => std::future::pending().await,
            Err(e) => std::panic::resume_unwind(e.into_panic()),
        }
    }
}

fn net_err(e: reqwest::Error) -> anyhow::Error {
    anyhow!(match () {
        _ if e.is_timeout() => "The request timed out.",
        _ if e.is_connect() => "Could not connect to the server.",
        _ if e.is_redirect() => "The server redirected the request.",
        _ => "The request failed.",
    })
}

fn pairs(q: &Value) -> impl Iterator<Item = (&str, String)> {
    let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
    let all = q.as_object().into_iter().flatten();
    all.flat_map(move |(k, v)| {
        let vs = v.as_array().map_or(std::slice::from_ref(v), Vec::as_slice);
        let vs = vs.iter().filter(|v| !v.is_null());
        vs.map(move |v| (k.as_str(), text(v)))
    })
}

fn bulk(method: &str) -> bool {
    matches!(
        method,
        "savePlayQueue"
            | "savePlayQueueByIndex"
            | "createPlaylist"
            | "updatePlaylist"
            | "star"
            | "unstar"
    )
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Session({})", self.server.id)
    }
}

impl Session {
    pub fn client() -> reqwest::Client {
        static HTTP: OnceLock<reqwest::Client> = OnceLock::new();
        HTTP.get_or_init(|| {
            #[expect(deprecated, reason = "Use ring without a second TLS provider")]
            let _ = rustls::crypto::ring::default_provider().install_default();
            let (ua, t) = (
                concat!("navify/", env!("CARGO_PKG_VERSION")),
                Duration::from_secs,
            );
            let same = reqwest::redirect::Policy::custom(|a| {
                let first = &a.previous()[0];
                let private = ["/api/", "/auth/"].iter().any(|p| first.path().contains(p))
                    || first.path().rsplit('/').next().is_some_and(bulk);
                match private && first.origin() != a.url().origin() {
                    true => a.stop(),
                    false => reqwest::redirect::Policy::default().redirect(a),
                }
            });
            let b = reqwest::Client::builder().user_agent(ua).redirect(same);
            let b = b.referer(false);
            let b = b.connect_timeout(t(10)).read_timeout(t(30));
            b.build().expect("HTTP client")
        })
        .clone()
    }

    pub fn new(server: Server) -> Self {
        let (jwt, http) = (Arc::new(Mutex::new(server.jwt.clone())), Self::client());
        Self { server, jwt, http }
    }

    pub fn same(&self, o: &Session) -> bool {
        Arc::ptr_eq(&self.jwt, &o.jwt)
    }

    pub fn renew(&mut self, new: Server) {
        *self.jwt.lock().expect("JWT lock") = new.jwt.clone();
        let old = &mut self.server;
        (old.salt, old.token, old.jwt) = (new.salt, new.token, new.jwt);
    }

    pub fn jwt(&self) -> String {
        self.jwt.lock().expect("JWT lock").clone()
    }

    pub async fn login(url: &str, user: &str, pass: &str) -> Result<Session> {
        let url = url.trim().split(['#', '?']).next().unwrap_or_default();
        let url = url.trim_end_matches('/');
        let url = url.strip_suffix("/app").unwrap_or(url);
        let mut url = format!("{}{url}", if url.contains("://") { "" } else { "https://" });
        let mut parsed = reqwest::Url::parse(&url).ok();
        if let Some(u) = parsed
            .as_mut()
            .filter(|u| u.has_authority() && u.username() != "")
        {
            let _ = (u.set_username(""), u.set_password(None));
            url = u.as_str().trim_end_matches('/').into();
        }
        let host = parsed.as_ref().and_then(reqwest::Url::host_str);
        let name = host.ok_or_else(|| anyhow!("The server address is not valid."))?;
        let [a, b] = [1, 2].map(|n| RandomState::new().hash_one(n));
        let salt = format!("{a:016x}{b:016x}");
        let digest = md5::compute(format!("{pass}{salt}"));
        let id = BuildHasherDefault::<DefaultHasher>::default().hash_one((&url, user));
        let mut s = Session::new(Server {
            id: format!("{id:016x}"),
            name: name.to_string(),
            user: user.to_string(),
            token: format!("{digest:x}"),
            url,
            salt,
            ..Server::default()
        });
        let ping_url = s.url("ping", &Value::Null);
        let probe = s.http.get(&ping_url).send().await.map_err(net_err)?;
        let mut end = probe.url().clone();
        let has_query = end.query() == ping_url.split_once('?').map(|p| p.1);
        end.set_query(None);
        if let Some(base) = end.as_str().strip_suffix("/rest/ping") {
            s.server.url = base.into();
        }
        let ping = if has_query {
            Self::response(probe).await?
        } else {
            s.get::<Value>("ping", (), "").await?
        };
        let ext = async {
            match ping["openSubsonic"] == true {
                true => s.extensions().await,
                false => Ok(Vec::new()),
            }
        };
        let native = async {
            if ping["type"] != "navidrome" {
                return Ok(Value::Null);
            }
            let body = json!({"username": user, "password": pass});
            let req = s.http.post(format!("{}/auth/login", s.server.url));
            let res = req.json(&body).send().await.map_err(net_err)?;
            let (ok, status) = (res.status().is_success(), res.status().as_u16());
            if !ok && status != 401 {
                return Ok(Value::Null);
            }
            let body: Value = res.json().await.unwrap_or_default();
            let refused = "The server refused the login. Check the username and password.";
            ensure!(ok, "{}", body["message"].as_str().unwrap_or(refused));
            Ok(body)
        };
        let (ext, body) = tokio::try_join!(ext, native)?;
        s.server.ext = ext;
        if body.is_null() {
            return Ok(s);
        }
        let get = |k: &str| match body[k].as_str() {
            Some(t) if !t.is_empty() => Ok(t.to_string()),
            _ => Err(anyhow!("The server login response has no {k}.")),
        };
        (s.server.salt, s.server.token) = (get("subsonicSalt")?, get("subsonicToken")?);
        (s.server.jwt, s.server.native) = (get("token")?, true);
        Ok(Session::new(s.server))
    }

    fn api_url(&self, method: &str, q: &Value) -> reqwest::Url {
        let (s, url) = (&self.server, format!("{}/rest/{method}", self.server.url));
        let auth = [
            ("c", "navify"),
            ("f", "json"),
            ("s", s.salt.as_str()),
            ("t", s.token.as_str()),
            ("u", s.user.as_str()),
            ("v", "1.16.1"),
        ];
        let mut url = reqwest::Url::parse_with_params(&url, auth).expect("the server URL is valid");
        url.query_pairs_mut().extend_pairs(pairs(q));
        url
    }

    pub fn url(&self, method: &str, q: &Value) -> String {
        self.api_url(method, q).into()
    }

    async fn response(res: reqwest::Response) -> Result<Value> {
        let status = res.status().as_u16();
        let invalid = || match status < 300 {
            true => anyhow!("The server returned an invalid response."),
            false => anyhow!("The server returned HTTP {status}."),
        };
        let mut v: Value = res.json().await.map_err(|_| invalid())?;
        let mut v = take(&mut v, "subsonic-response");
        ensure!(v.is_object(), invalid());
        failed(&mut v)?;
        ensure!(status < 300, invalid());
        Ok(v)
    }

    async fn send(&self, method: &str, url: reqwest::Url) -> Result<Value> {
        let req = if bulk(method) && self.server.ext.iter().any(|e| e == "formPost") {
            let url = String::from(url);
            let at = url.find('?').expect("the URL has API parameters");
            self.http
                .post(&url[..at])
                .header(
                    reqwest::header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                )
                .body(Bytes::from(url).slice(at + 1..))
        } else {
            self.http.get(url)
        };
        Self::response(req.send().await.map_err(net_err)?).await
    }

    async fn get<T: Data>(&self, method: &str, q: impl Into<Value>, ptr: &str) -> Result<T> {
        parse(self.raw(method, q.into(), ptr).await?)
    }

    async fn raw(&self, method: &str, q: Value, ptr: &str) -> Result<Value> {
        let mut v = self.send(method, self.api_url(method, &q)).await?;
        Ok(v.pointer_mut(ptr).map(Value::take).unwrap_or_default())
    }

    async fn list<T: Data>(
        &self,
        method: &str,
        q: Value,
        [kind, key]: [&str; 2],
    ) -> Result<(Value, Vec<T>)> {
        let res = self
            .http
            .get(self.api_url(method, &q))
            .send()
            .await
            .map_err(net_err)?;
        if !res.status().is_success() {
            return Self::response(res).await.map(|v| (v, Vec::new()));
        }
        let body = res.bytes().await.map_err(net_err)?;
        let (meta, mut items) = rows(&body, &["subsonic-response", kind, key])?;
        items.shrink_to_fit();
        Ok((meta, items))
    }

    async fn nd<T: Data>(&self, path: &str, q: impl Into<Value>) -> Result<(Vec<T>, usize)> {
        let (url, mut q) = (format!("{}/api/{path}", self.server.url), q.into());
        if matches!(path, "album" | "song" | "artist") {
            q["missing"] = false.into();
        }
        let url = reqwest::Url::parse_with_params(&url, pairs(&q))?;
        let req = self.http.get(url);
        let req = req.header("x-nd-authorization", format!("Bearer {}", self.jwt()));
        let res = req.send().await.map_err(net_err)?;
        let header = |k| res.headers().get(k).and_then(|v| v.to_str().ok());
        if let Some(t) = header("x-nd-authorization").filter(|t| !t.is_empty()) {
            *self.jwt.lock().expect("JWT lock") = t.to_string();
        }
        let total = header("x-total-count").and_then(|v| v.parse().ok());
        let status = res.status().as_u16();
        if status == 401 {
            let msg = "The server session expired. Log in again.";
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, msg).into());
        }
        let http = format!("The server returned HTTP {status}.");
        ensure!(res.status().is_success(), http);
        let body = res.bytes().await.map_err(net_err)?;
        let result = rows(&body, &[]);
        if body.len() > 1 << 20 {
            drop(body);
            trim();
        }
        Ok((result?.1, total.unwrap_or_default()))
    }

    async fn act(&self, method: &str, q: impl Into<Value>) -> Result<()> {
        self.raw(method, q.into(), "").await.map(drop)
    }

    async fn detail<T: Data, U: Data>(&self, kind: &str, id: &str, k: &str) -> Result<(T, Vec<U>)> {
        let method = format!("get{}{}", kind[..1].to_uppercase(), &kind[1..]);
        let (meta, list) = self.list(&method, json!({"id": id}), [kind, k]).await?;
        Ok((parse(meta)?, list))
    }

    pub fn stream_url(&self, song: &Song, format: Option<&str>, br: u32) -> (String, bool) {
        if !song.url.is_empty() {
            return (song.url.to_string(), true);
        }
        let q = json!({"id": song.id, "format": format, "maxBitRate": (br > 0).then_some(br)});
        let same = format.is_none_or(|f| f == "raw" || f == &*song.suffix);
        let transcoded = !same || (br > 0 && (song.bit_rate == 0 || br < song.bit_rate));
        (self.url("stream", &q), transcoded)
    }
}
