use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::io::{Error, ErrorKind};
use std::slice;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Result, anyhow, ensure};
use bytes::Bytes;
pub(crate) use navify_audio::trim;
use reqwest::{RequestBuilder, Response, Url, header, redirect::Policy};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use json::{check_status, grouped_artist_rows, rows, song_rows, take};

mod covers;
mod edits;
mod index;
mod json;
mod library;
mod models;
mod pool;
mod search;

pub(crate) use {
    covers::cover_name,
    json::{PARAGRAPHS, server_error},
    pool::POOL,
    search::{latin, top},
};
pub use {
    covers::{THUMB, cache_dir, cache_files, crop, prune},
    json::parse,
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

#[derive(Clone)]
pub struct Session {
    pub server: Server,
    jwt: Arc<Mutex<String>>,
    http: reqwest::Client,
}

pub trait Data: DeserializeOwned + Default {}
impl<T: DeserializeOwned + Default> Data for T {}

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

fn query_pairs(query: &Value) -> impl Iterator<Item = (&str, String)> {
    let set = query.as_object().into_iter().flatten();
    set.flat_map(|(key, value)| {
        let values = value.as_array().map_or(slice::from_ref(value), |all| all);
        let known = values.iter().filter(|value| !value.is_null());
        let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), Into::into);
        known.map(move |value| (key.as_str(), text(value)))
    })
}

fn is_bulk(method: &str) -> bool {
    let edits = ["createPlaylist", "updatePlaylist", "star", "unstar"];
    edits.contains(&method) || method.starts_with("savePlayQueue")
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
    let status = response.status().as_u16();
    let invalid = || match status < 300 {
        true => anyhow!("The server returned an invalid response."),
        false => anyhow!("The server returned HTTP {status}."),
    };
    let mut raw = response.json().await.map_err(|_| invalid())?;
    let body = take(&mut raw, "subsonic-response");
    ensure!(body.is_object(), invalid());
    check_status(&body)?;
    ensure!(status < 300, invalid());
    Ok(body)
}

async fn read_body<T>(res: Response, parse: impl FnOnce(&[u8]) -> Result<T>) -> Result<T> {
    let body = res.bytes().await.map_err(net_err)?;
    let result = parse(&body);
    if body.len() > TRIM_AFTER_BYTES {
        drop(body);
        trim();
    }
    result
}

async fn read_rows<T: Data>(res: Response, path: &[&str]) -> Result<(Value, Vec<T>)> {
    read_body(res, |body| rows(body, path)).await
}

impl Session {
    pub fn client() -> reqwest::Client {
        static HTTP: OnceLock<reqwest::Client> = OnceLock::new();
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

    pub fn new(server: Server) -> Self {
        Self {
            jwt: Arc::new(Mutex::new(server.jwt.clone())),
            http: Self::client(),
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
        let ping_url = session.api_url("ping", &Value::Null);
        let http = " If the server uses HTTP, start the address with http://.";
        let hint = if address.contains("://") { "" } else { http };
        let probe = send(session.http.get(ping_url.clone())).await;
        let probe = probe.map_err(|e| anyhow!("{e}{hint}"))?;
        let reached = probe.url().as_str().split(['?', '#']).next();
        if let Some(base) = reached.and_then(|u| u.strip_suffix("/rest/ping")) {
            session.server.url = base.into();
        }
        let ping = match probe.url().query() == ping_url.query() {
            true => read_response(probe).await?,
            false => session.get::<Value>("ping", (), "").await?,
        };
        let ext = async {
            match ping["openSubsonic"] == true {
                true => session.extensions().await,
                false => Ok(Vec::new()),
            }
        };
        let native = session.native_login(ping["type"] == "navidrome", user, password);
        let (ext, native) = tokio::try_join!(ext, native)?;
        let mut server = native.unwrap_or(session.server);
        server.ext = ext;
        Ok(Session::new(server))
    }

    async fn native_login(&self, ok: bool, user: &str, password: &str) -> Result<Option<Server>> {
        if !ok {
            return Ok(None);
        }
        let body = json!({"username": user, "password": password});
        let url = format!("{}/auth/login", self.server.url);
        let response = send(self.http.post(url).json(&body)).await?;
        let (status, code) = (response.status(), response.status().as_u16());
        let transient = code == 429 || code >= 500;
        ensure!(!transient, "The server returned HTTP {code}.");
        if !status.is_success() && status != 401 {
            return Ok(None);
        }
        let body: Value = response.json().await.unwrap_or_default();
        let refused = "The server refused the login. Check the username and password.";
        let message = body["message"].as_str().unwrap_or(refused);
        ensure!(status != 401, "{message}");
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

    fn api_url(&self, method: &str, query: &Value) -> Url {
        let s = &self.server;
        let url = format!("{}/rest/{method}?c=navify&f=json&v=1.13.0", s.url);
        let auth = [("u", &s.user), ("t", &s.token), ("s", &s.salt)];
        let mut url = Url::parse_with_params(&url, auth).expect("the server URL is valid");
        url.query_pairs_mut().extend_pairs(query_pairs(query));
        url
    }

    async fn call(&self, method: &str, url: Url) -> Result<Value> {
        let request = if is_bulk(method) && self.server.supports("formPost") {
            let url = String::from(url);
            let start = url.find('?').expect("the URL has API parameters");
            self.http
                .post(&url[..start])
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Bytes::from(url).slice(start + 1..))
        } else {
            self.http.get(url)
        };
        read_response(send(request).await?).await
    }

    async fn get<T: Data>(&self, method: &str, query: impl Into<Value>, ptr: &str) -> Result<T> {
        let url = self.api_url(method, &query.into());
        let mut body = self.call(method, url).await?;
        parse(body.pointer_mut(ptr).map(Value::take).unwrap_or_default())
    }

    async fn act(&self, method: &str, query: Value) -> Result<()> {
        self.get::<Value>(method, query, "").await.map(drop)
    }

    async fn list_res(&self, m: &str, q: Value) -> Result<Response> {
        let res = send(self.http.get(self.api_url(m, &q))).await?;
        if !res.status().is_success() {
            let error = read_response(res).await;
            return Err(error.expect_err("a failed status is an error"));
        }
        Ok(res)
    }

    async fn list<T: Data>(&self, m: &str, q: Value, [k, f]: [&str; 2]) -> Result<(Value, Vec<T>)> {
        read_rows(self.list_res(m, q).await?, &["subsonic-response", k, f]).await
    }

    async fn list_songs(&self, m: &str, q: Value, [k, f]: [&str; 2]) -> Result<(Value, Vec<Song>)> {
        let res = self.list_res(m, q).await?;
        read_body(res, |body| song_rows(body, &["subsonic-response", k, f])).await
    }

    async fn grouped_list(&self, m: &str, root: &str) -> Result<Vec<Artist>> {
        let res = self.list_res(m, Value::Null).await?;
        read_body(res, |body| grouped_artist_rows(body, root)).await
    }

    async fn pair<T: Data, U: Data>(&self, m: &str, id: &str, p: [&str; 2]) -> Result<(T, Vec<U>)> {
        let (meta, list) = self.list(m, json!({"id": id}), p).await?;
        Ok((parse(meta)?, list))
    }

    async fn pair_songs<T: Data>(&self, m: &str, id: &str, p: [&str; 2]) -> Result<(T, Vec<Song>)> {
        let (meta, list) = self.list_songs(m, json!({"id": id}), p).await?;
        Ok((parse(meta)?, list))
    }

    async fn nd_res(&self, path: &str, mut query: Value) -> Result<(Response, usize)> {
        if matches!(path, "album" | "song" | "artist") {
            query["missing"] = false.into();
        }
        let url = format!("{}/api/{path}", self.server.url);
        let url = Url::parse_with_params(&url, query_pairs(&query))?;
        let token = format!("Bearer {}", self.jwt());
        let res = send(self.http.get(url).header("x-nd-authorization", token)).await?;
        let header = |name| res.headers().get(name)?.to_str().ok();
        if let Some(new) = header("x-nd-authorization").filter(|t| !t.is_empty()) {
            *self.jwt.lock().expect("JWT lock") = new.to_string();
        }
        let total = header("x-total-count").and_then(|c| c.parse().ok());
        let (status, code) = (res.status(), res.status().as_u16());
        if status == 401 {
            let msg = "The server session expired.";
            return Err(Error::new(ErrorKind::PermissionDenied, msg).into());
        }
        ensure!(status.is_success(), "The server returned HTTP {code}.");
        Ok((res, total.unwrap_or_default()))
    }

    async fn nd<T: Data>(&self, path: &str, query: Value) -> Result<(Vec<T>, usize)> {
        let (res, total) = self.nd_res(path, query).await?;
        Ok((read_rows(res, &[]).await?.1, total))
    }

    async fn nd_songs(&self, query: Value) -> Result<(Vec<Song>, usize)> {
        let (res, total) = self.nd_res("song", query).await?;
        Ok((read_body(res, |body| song_rows(body, &[])).await?.1, total))
    }

    pub fn stream_url(&self, song: &Song, format: Option<&str>, max_rate: u32) -> (String, bool) {
        if !song.url.is_empty() {
            return (song.url.to_string(), true);
        }
        let limit = (max_rate > 0).then_some(max_rate);
        let query = json!({"id": song.id, "format": format, "maxBitRate": limit});
        let same = format.is_none_or(|f| f == "raw" || f == &*song.suffix);
        let lower = limit.is_some_and(|max| song.bit_rate == 0 || max < song.bit_rate);
        (self.api_url("stream", &query).into(), !same || lower)
    }
}

#[test]
fn a_server_address_keeps_its_host_and_drops_the_credentials() {
    let address = |input| server_address(input).expect("a valid address");
    assert_eq!(address("app"), ("https://app".into(), "app".into()));
    assert_eq!(address("http://app/").0, "http://app");
    assert_eq!(
        address("https://:secret@host/nd/app/#/album").0,
        "https://host/nd"
    );
    assert_eq!(address("u:p@[::1]:4533/app?x=1").0, "https://[::1]:4533");
}
