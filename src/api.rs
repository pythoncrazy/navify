use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::time::Duration;
use std::{borrow::Cow, io::Error, io::ErrorKind, slice, sync::Arc, sync::Mutex, sync::OnceLock};

use anyhow::{Result, anyhow, ensure};
use bytes::Bytes;
use iced::futures::future::OptionFuture;
pub(crate) use navify_audio::trim;
use reqwest::{RequestBuilder, Response, Url, header, redirect::Policy};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use json::{Group, check_status, rows};

mod covers;
mod edits;
mod index;
pub(crate) mod json;
mod library;
mod models;
mod pool;
pub(crate) mod search;

pub(crate) use {
    covers::cover_name,
    json::{PARAGRAPHS, server_error},
    pool::{POOL, empty_artists, empty_str},
    search::{fold_into, latin, top},
};
pub use {
    covers::{THUMB, cache_dir, cache_files, crop, prune},
    models::*,
    search::{Hay, find, fold, hay, rank},
};

const TRIM_AFTER_BYTES: usize = 1 << 20;
pub(crate) const POPULAR: usize = 10;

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

impl Server {
    pub fn supports(&self, extension: &str) -> bool {
        self.ext.iter().any(|e| e == extension)
    }
}

#[derive(Clone, Copy)]
pub(super) struct LazyClient;

impl LazyClient {
    pub(super) fn get(self, url: impl reqwest::IntoUrl) -> RequestBuilder {
        Session::client().get(url)
    }
}

static HTTP: OnceLock<reqwest::Client> = OnceLock::new();

#[derive(Clone)]
pub struct Session {
    pub server: Server,
    jwt: Arc<Mutex<String>>,
    pub(super) http: LazyClient,
}

pub trait Data: DeserializeOwned + Default + 'static {}
impl<T: DeserializeOwned + Default + 'static> Data for T {}

type List<T> = Result<(Value, Vec<T>)>;

pub(crate) async fn opt<T, F: Future<Output = Result<T>>>(f: Option<F>) -> Result<Option<T>> {
    OptionFuture::from(f).await.transpose()
}

pub(crate) async fn off<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    match tokio::task::spawn_blocking(f).await {
        Ok(v) => v,
        Err(e) if e.is_cancelled() => std::future::pending().await,
        Err(e) => std::panic::resume_unwind(e.into_panic()),
    }
}

pub(super) async fn pooled<T>(f: impl Future<Output = T>) -> T {
    POOL.scope(Default::default(), f).await
}

fn net_err(e: reqwest::Error) -> anyhow::Error {
    Error::new(ErrorKind::NotConnected, navify_audio::net_error(&e)).into()
}

fn query_pairs(query: &Value) -> impl Iterator<Item = (&str, Cow<'_, str>)> {
    query.as_object().into_iter().flatten().flat_map(|(k, v)| {
        let all = v.as_array().map_or(slice::from_ref(v), Vec::as_slice);
        all.iter().filter(|v| !v.is_null()).map(move |v| {
            let text = v
                .as_str()
                .map_or_else(|| v.to_string().into(), Cow::Borrowed);
            (k.as_str(), text)
        })
    })
}

fn http_err(status: reqwest::StatusCode) -> anyhow::Error {
    anyhow!("The server returned HTTP {}.", status.as_u16())
}

fn is_bulk(method: &str) -> bool {
    let edits = ["createPlaylist", "updatePlaylist", "star", "unstar"];
    edits.contains(&method) || method.starts_with("savePlayQueue")
}

pub(crate) fn valid_url(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
}

fn server_address(input: &str) -> Result<(String, String)> {
    let input = input.trim();
    let prefix = ["https://", ""][usize::from(input.contains("://"))];
    let invalid = || anyhow!("The server address is not valid.");
    let mut url = Url::parse(&format!("{prefix}{input}")).map_err(|_| invalid())?;
    let name = url.host_str().ok_or_else(invalid)?.to_string();
    let path = url.path().trim_end_matches('/');
    let api = path.rsplit_once("/rest/").filter(|(_, m)| !m.contains('/'));
    let path = api.map_or(path, |(base, _)| base);
    let base = path.strip_suffix("/app").or(path.strip_suffix("/rest"));
    let path = base.unwrap_or(path).to_owned();
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    let _ = (url.set_username(""), url.set_password(None));
    Ok((url.as_str().trim_end_matches('/').into(), name))
}

async fn send(request: RequestBuilder) -> Result<Response> {
    request.send().await.map_err(net_err)
}

async fn read_response(response: Response) -> Result<Value> {
    let status = response.status();
    let invalid = || match status.is_success() {
        true => anyhow!("The server returned an invalid response."),
        false => http_err(status),
    };
    let mut raw: Value = response.json().await.map_err(|_| invalid())?;
    let body = raw
        .get_mut("subsonic-response")
        .map_or(Value::Null, Value::take);
    ensure!(body.is_object(), invalid());
    check_status(&body)?;
    ensure!(status.is_success(), invalid());
    Ok(body)
}

async fn read_rows<T: Data>(res: Response, native: bool, path: &[&str]) -> List<T> {
    let body = res.bytes().await.map_err(net_err)?;
    let result = json::with_native(native, || rows(&body, path));
    if body.len() > TRIM_AFTER_BYTES {
        drop(body);
        trim();
    }
    result
}

impl Session {
    pub fn client() -> reqwest::Client {
        HTTP.get_or_init(|| {
            let redirects = Policy::custom(|attempt| {
                let first = &attempt.previous()[0];
                let path = first.path();
                let private = ["/api/", "/auth/"].iter().any(|part| path.contains(part))
                    || path.rsplit('/').next().is_some_and(is_bulk);
                match private && first.origin() != attempt.url().origin() {
                    true => attempt.stop(),
                    false => Policy::default().redirect(attempt),
                }
            });
            #[expect(deprecated, reason = "Use ring without a second TLS provider")]
            let _ = rustls::crypto::ring::default_provider().install_default();
            reqwest::Client::builder()
                .user_agent(concat!("navify/", env!("CARGO_PKG_VERSION")))
                .redirect(redirects)
                .referer(false)
                .connect_timeout(Duration::from_secs(10))
                .read_timeout(Duration::from_secs(30))
                .build()
                .expect("HTTP client")
        })
        .clone()
    }

    async fn http(&self) -> reqwest::Client {
        match HTTP.get() {
            Some(c) => c.clone(),
            None => off(Self::client).await,
        }
    }

    pub fn new(server: Server) -> Self {
        Self {
            jwt: Arc::new(Mutex::new(server.jwt.clone())),
            http: LazyClient,
            server,
        }
    }

    pub(crate) fn guard(&self) -> impl FnOnce(&Self) -> bool + use<> {
        let jwt = self.jwt.clone();
        move |s| Arc::ptr_eq(&s.jwt, &jwt)
    }

    pub fn renew(&mut self, new: Server) {
        *self.jwt.lock().expect("JWT lock") = new.jwt.clone();
        let old = &mut self.server;
        (old.salt, old.token, old.jwt, old.native) = (new.salt, new.token, new.jwt, new.native);
    }

    pub fn jwt(&self) -> String {
        self.jwt.lock().expect("JWT lock").clone()
    }

    pub async fn login(address: &str, user: &str, password: &str) -> Result<Session> {
        let ((url, name), user) = (server_address(address)?, user.trim());
        let id = BuildHasherDefault::<DefaultHasher>::default().hash_one((&url, user));
        let salt = format!("{:032x}", fastrand::u128(..));
        let token = format!("{:x}", md5::compute(format!("{password}{salt}")));
        let mut session = Session::new(Server {
            id: format!("{id:016x}"),
            name,
            url,
            user: user.to_string(),
            salt,
            token,
            ..Server::default()
        });
        let ping_url = session.api_url("ping", &Value::Null)?;
        let http = " If the server uses HTTP, start the address with http://.";
        let hint = if address.contains("://") { "" } else { http };
        let probe = send(session.http().await.get(ping_url.clone())).await;
        let probe = probe.map_err(|e| anyhow!("{e}{hint}"))?;
        let reached = probe.url().as_str().split(['?', '#']).next();
        if let Some(base) = reached.and_then(|u| {
            u.strip_suffix("/rest/ping.view")
                .or_else(|| u.strip_suffix("/rest/ping"))
        }) {
            session.server.url = base.into();
        }
        let ping = match probe.url().query() == ping_url.query() {
            true => read_response(probe).await?,
            false => session.get::<Value>("ping", (), "").await?,
        };
        let ext = (ping["openSubsonic"] == true).then(|| session.extensions());
        let native = (ping["type"] == "navidrome").then(|| session.native_login(password));
        let (ext, native) = tokio::try_join!(opt(ext), opt(native))?;
        let mut server = native.flatten().unwrap_or(session.server);
        server.ext = ext.unwrap_or_default();
        Ok(Session::new(server))
    }

    pub(crate) async fn native_login(&self, password: &str) -> Result<Option<Server>> {
        let body = json!({"username": &self.server.user, "password": password});
        let url = format!("{}/auth/login", self.server.url);
        let response = send(self.http().await.post(url).json(&body)).await?;
        let status = response.status();
        if status == 429 || status.is_server_error() {
            return Err(Error::new(ErrorKind::NotConnected, http_err(status)).into());
        }
        if !status.is_success() && status != 401 {
            return Ok(None);
        }
        let body: Value = response.json().await.unwrap_or_default();
        let refused = "The server refused the login. Check the username and password.";
        let msg = body["message"].as_str().unwrap_or(refused);
        ensure!(status != 401, "{msg}");
        let field = |key: &str| match body[key].as_str() {
            Some(text) if !text.is_empty() => Ok(text.to_string()),
            _ => Err(anyhow!("The server login response has no {key}.")),
        };
        Ok(Some(Server {
            salt: field("subsonicSalt")?,
            token: field("subsonicToken")?,
            jwt: field("token")?,
            native: true,
            ..self.server.clone()
        }))
    }

    fn api_url(&self, method: &str, query: &Value) -> Result<Url> {
        let s = &self.server;
        let v = ["1.13.0", "1.16.1"][usize::from(s.native || !s.ext.is_empty())];
        let url = format!("{}/rest/{method}?c=navify&f=json&v={v}", s.url);
        let auth = [("u", &s.user), ("t", &s.token), ("s", &s.salt)];
        let mut url = Url::parse_with_params(&url, auth)
            .map_err(|_| anyhow!("The server address is not valid."))?;
        url.query_pairs_mut().extend_pairs(query_pairs(query));
        Ok(url)
    }

    async fn call(&self, method: &str, url: Url) -> Result<Value> {
        let http = self.http().await;
        let request = if is_bulk(method) && self.server.supports("formPost") {
            let url = String::from(url);
            let start = url.find('?').expect("the URL has API parameters");
            http.post(&url[..start])
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Bytes::from(url).slice(start + 1..))
        } else {
            http.get(url)
        };
        read_response(send(request).await?).await
    }

    async fn get<T: Data>(&self, method: &str, query: impl Into<Value>, ptr: &str) -> Result<T> {
        let url = self.api_url(method, &query.into())?;
        let mut body = self.call(method, url).await?;
        let val = body.pointer_mut(ptr).map(Value::take).unwrap_or_default();
        json::with_native(self.server.native, || json::parse(val))
    }

    async fn act(&self, method: &str, query: Value) -> Result<()> {
        let url = self.api_url(method, &query)?;
        self.call(method, url).await.map(drop)
    }

    async fn list<T: Data>(&self, m: &str, q: impl Into<Value>, p: &str) -> List<T> {
        let (k, f) = p.split_once('/').expect("list path");
        let res = send(self.http().await.get(self.api_url(m, &q.into())?)).await?;
        if !res.status().is_success() {
            return Err(read_response(res).await.expect_err("failed status"));
        }
        read_rows(res, self.server.native, &["subsonic-response", k, f]).await
    }

    async fn vec<T: Data>(&self, m: &str, q: impl Into<Value>, p: &str) -> Result<Vec<T>> {
        Ok(self.list(m, q, p).await?.1)
    }

    async fn grouped_list(&self, m: &str, p: &str) -> Result<Vec<Artist>> {
        let groups = self.vec::<Option<Group>>(m, (), p).await?;
        let flat = groups.into_iter().flatten().flat_map(|g| g.artist);
        Ok(flat.flatten().collect())
    }

    async fn pair<T: Data, U: Data>(&self, m: &str, id: &str, p: &str) -> Result<(T, Vec<U>)> {
        let (meta, list) = self.list(m, json!({"id": id}), p).await?;
        Ok((
            json::with_native(self.server.native, || json::parse(meta))?,
            list,
        ))
    }

    async fn nd<T: Data>(&self, path: &str, mut query: Value) -> Result<(Vec<T>, usize)> {
        if matches!(path, "album" | "song" | "artist") {
            query["missing"] = false.into();
        }
        let url = format!("{}/api/{path}", self.server.url);
        let url = Url::parse_with_params(&url, query_pairs(&query))?;
        let sent = self.jwt();
        let token = format!("Bearer {sent}");
        let res = send(
            self.http()
                .await
                .get(url)
                .header("x-nd-authorization", token),
        )
        .await?;
        let header = |name| res.headers().get(name)?.to_str().ok();
        let status = res.status();
        if status.is_success()
            && let Some(new) = header("x-nd-authorization").filter(|t| !t.is_empty())
        {
            let mut jwt = self.jwt.lock().expect("JWT lock");
            if *jwt == sent {
                *jwt = new.to_string();
            }
        }
        let total = header("x-total-count")
            .and_then(|c| c.parse().ok())
            .unwrap_or_default();
        if status == 401 {
            let msg = "The server session expired.";
            return Err(Error::new(ErrorKind::PermissionDenied, msg).into());
        }
        ensure!(status.is_success(), http_err(status));
        Ok((read_rows(res, true, &[]).await?.1, total))
    }

    pub fn stream_url(&self, song: &Song, format: Option<&str>, max_rate: u32) -> (String, bool) {
        if !song.url.is_empty() {
            return (song.url.to_string(), true);
        }
        let limit = (max_rate > 0).then_some(max_rate);
        let query = json!({"id": song.id, "format": format, "maxBitRate": limit});
        let same = format.is_none_or(|f| f == "raw" || f == &*song.suffix);
        let lower = limit.is_some_and(|max| song.bit_rate == 0 || max < song.bit_rate);
        let url = self.api_url("stream", &query).map(String::from);
        (url.unwrap_or_default(), !same || lower)
    }
}
