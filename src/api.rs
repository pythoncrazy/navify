use std::collections::hash_map::RandomState;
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

use json::{check_status, rows, take};

mod covers;
mod edits;
mod index;
mod json;
mod library;
mod models;
mod pool;
mod search;

pub use {
    covers::{THUMB, cache_dir, cache_files, crop, prune},
    json::parse,
    models::*,
    search::{Hay, find, fold, hay, rank},
};
pub(crate) use {
    json::PARAGRAPHS,
    pool::POOL,
    search::{latin, top},
};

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

fn net_err(e: reqwest::Error) -> anyhow::Error {
    let text = match () {
        _ if e.is_timeout() => "The request timed out.",
        _ if e.is_connect() => "Could not connect to the server.",
        _ if e.is_redirect() => "The server redirected the request.",
        _ => "The request failed.",
    };
    let cause = std::iter::successors(std::error::Error::source(&e), |e| e.source()).last();
    match cause.filter(|_| !e.is_timeout()) {
        Some(cause) => anyhow!("{text} {cause}."),
        None => anyhow!(text),
    }
}

fn query_pairs(query: &Value) -> impl Iterator<Item = (&str, String)> {
    let set = query.as_object().into_iter().flatten();
    set.flat_map(|(key, value)| {
        let values = value.as_array().map_or(slice::from_ref(value), |all| all);
        let known = values.iter().filter(|value| !value.is_null());
        let text = |value: &Value| value.as_str().map_or_else(|| value.to_string(), Into::into);
        known.map(move |value| (key.as_str(), text(value)))
    })
}

fn is_bulk(method: &str) -> bool {
    let edits = ["createPlaylist", "updatePlaylist", "star", "unstar"];
    edits.contains(&method) || method.starts_with("savePlayQueue")
}

fn server_address(input: &str) -> Result<(String, String)> {
    let input = input.trim();
    let address = match input.contains("://") {
        true => input.to_string(),
        false => format!("https://{input}"),
    };
    let invalid = || anyhow!("The server address is not valid.");
    let mut url = Url::parse(&address).map_err(|_| invalid())?;
    let name = url.host_str().ok_or_else(invalid)?.to_string();
    let path = url.path().trim_end_matches('/');
    let api = path
        .rsplit_once("/rest/")
        .filter(|(_, method)| !method.contains('/'));
    let path = api.map_or(path, |(base, _)| base);
    let base = ["/app", "/rest"]
        .iter()
        .find_map(|end| path.strip_suffix(end));
    let path = base.unwrap_or(path).to_string();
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
    let body = response.json().await;
    let mut body = take(&mut body.map_err(|_| invalid())?, "subsonic-response");
    ensure!(body.is_object(), invalid());
    check_status(&mut body)?;
    ensure!(status < 300, invalid());
    Ok(body)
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

    pub fn same(&self, other: &Session) -> bool {
        Arc::ptr_eq(&self.jwt, &other.jwt)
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
        let [a, b] = [1, 2].map(|n| RandomState::new().hash_one(n));
        let salt = format!("{a:016x}{b:016x}");
        let digest = md5::compute(format!("{password}{salt}"));
        let mut session = Session::new(Server {
            id: format!("{id:016x}"),
            name,
            url,
            user: user.to_string(),
            salt,
            token: format!("{digest:x}"),
            ..Server::default()
        });
        let ping_url = session.api_url("ping", &Value::Null);
        let hint = match address.contains("://") {
            true => "",
            false => " If the server uses HTTP, start the address with http://.",
        };
        let probe = send(session.http.get(ping_url.clone())).await;
        let probe = probe.map_err(|e| anyhow!("{e}{hint}"))?;
        let mut reached = probe.url().clone();
        let kept_query = reached.query() == ping_url.query();
        reached.set_query(None);
        if let Some(base) = reached.as_str().strip_suffix("/rest/ping") {
            session.server.url = base.into();
        }
        let ping = match kept_query {
            true => read_response(probe).await?,
            false => session.get::<Value>("ping", (), "").await?,
        };
        let extensions = async {
            match ping["openSubsonic"] == true {
                true => session.extensions().await,
                false => Ok(Vec::new()),
            }
        };
        let native = async {
            if ping["type"] != "navidrome" {
                return Ok(Value::Null);
            }
            let body = json!({"username": user, "password": password});
            let url = format!("{}/auth/login", session.server.url);
            let response = send(session.http.post(url).json(&body)).await?;
            let status = response.status();
            if !status.is_success() && status != 401 {
                return Ok(Value::Null);
            }
            let body: Value = response.json().await.unwrap_or_default();
            let refused = "The server refused the login. Check the username and password.";
            let message = body["message"].as_str().unwrap_or(refused);
            ensure!(status != 401, "{message}");
            Ok(body)
        };
        let (extensions, native) = tokio::try_join!(extensions, native)?;
        session.server.ext = extensions;
        if native.is_null() {
            return Ok(session);
        }
        let field = |key: &str| match native[key].as_str() {
            Some(text) if !text.is_empty() => Ok(text.to_string()),
            _ => Err(anyhow!("The server login response has no {key}.")),
        };
        Ok(Session::new(Server {
            salt: field("subsonicSalt")?,
            token: field("subsonicToken")?,
            jwt: field("token")?,
            native: true,
            ..session.server
        }))
    }

    fn api_url(&self, method: &str, query: &Value) -> Url {
        let server = &self.server;
        let auth = [
            ("c", "navify"),
            ("f", "json"),
            ("s", &server.salt),
            ("t", &server.token),
            ("u", &server.user),
            ("v", "1.13.0"),
        ];
        let url = format!("{}/rest/{method}", server.url);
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

    async fn list<T: Data>(
        &self,
        method: &str,
        query: Value,
        [kind, key]: [&str; 2],
    ) -> Result<(Value, Vec<T>)> {
        let response = send(self.http.get(self.api_url(method, &query))).await?;
        if !response.status().is_success() {
            return Ok((read_response(response).await?, Vec::new()));
        }
        let body = response.bytes().await.map_err(net_err)?;
        let (meta, mut items) = rows(&body, &["subsonic-response", kind, key])?;
        items.shrink_to_fit();
        Ok((meta, items))
    }

    async fn detail<T: Data, U: Data>(
        &self,
        method: &str,
        id: &str,
        path: [&str; 2],
    ) -> Result<(T, Vec<U>)> {
        let (meta, list) = self.list(method, json!({"id": id}), path).await?;
        Ok((parse(meta)?, list))
    }

    async fn nd<T: Data>(&self, path: &str, mut query: Value) -> Result<(Vec<T>, usize)> {
        if matches!(path, "album" | "song" | "artist") {
            query["missing"] = false.into();
        }
        let url = format!("{}/api/{path}", self.server.url);
        let url = Url::parse_with_params(&url, query_pairs(&query))?;
        let token = format!("Bearer {}", self.jwt());
        let response = send(self.http.get(url).header("x-nd-authorization", token)).await?;
        let header = |name| response.headers().get(name)?.to_str().ok();
        if let Some(new) = header("x-nd-authorization").filter(|t| !t.is_empty()) {
            *self.jwt.lock().expect("JWT lock") = new.to_string();
        }
        let total = header("x-total-count").and_then(|count| count.parse().ok());
        let status = response.status();
        if status == 401 {
            let message = "The server session expired. Log in again.";
            return Err(Error::new(ErrorKind::PermissionDenied, message).into());
        }
        let code = status.as_u16();
        ensure!(status.is_success(), "The server returned HTTP {code}.");
        let body = response.bytes().await.map_err(net_err)?;
        let result = rows(&body, &[]);
        if body.len() > 1 << 20 {
            drop(body);
            trim();
        }
        Ok((result?.1, total.unwrap_or_default()))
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

#[test]
fn a_new_login_without_the_native_api_uses_only_subsonic() {
    let jwt = "old".into();
    let mut session = Session::new(Server {
        native: true,
        jwt,
        ..Default::default()
    });
    session.renew(Server::default());
    assert!(!session.server.native && session.jwt().is_empty());
}
