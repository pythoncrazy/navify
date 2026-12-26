use std::{
    borrow::Cow,
    cell::RefCell,
    sync::{Arc, LazyLock},
};

use hashbrown::HashSet;
use serde::{Deserialize, Deserializer};

use super::Artist;

#[derive(Default)]
pub(crate) struct Pool(HashSet<Arc<str>>, HashSet<Arc<[Artist]>>);

tokio::task_local! { pub(crate) static POOL: RefCell<Pool>; }

pub(crate) fn empty_str() -> Arc<str> {
    static EMPTY: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from(""));
    EMPTY.clone()
}

pub(crate) fn empty_artists() -> Arc<[Artist]> {
    static EMPTY: LazyLock<Arc<[Artist]>> = LazyLock::new(|| Arc::from([]));
    EMPTY.clone()
}

pub(super) fn intern(s: &str) -> Arc<str> {
    if s.is_empty() {
        return empty_str();
    }
    POOL.try_with(|p| p.borrow_mut().0.get_or_insert_with(s, |s| s.into()).clone())
        .unwrap_or_else(|_| s.into())
}

pub(super) fn intern_round(cover: &str) -> Arc<str> {
    if cover.is_empty() || cover.starts_with("o:") {
        return intern(cover);
    }
    if cover.len() <= 126 {
        let mut buf = [0u8; 128];
        buf[..2].copy_from_slice(b"o:");
        buf[2..2 + cover.len()].copy_from_slice(cover.as_bytes());
        return intern(std::str::from_utf8(&buf[..2 + cover.len()]).expect("valid utf-8"));
    }
    intern(&format!("o:{cover}"))
}

pub(super) fn intern_list(mut list: Vec<Artist>) -> Arc<[Artist]> {
    if list.is_empty() {
        return empty_artists();
    }
    POOL.try_with(|p| {
        let mut p = p.borrow_mut();
        if let Some(hit) = p.1.get(list.as_slice()) {
            return hit.clone();
        }
        let shared: Arc<[Artist]> = std::mem::take(&mut list).into();
        p.1.insert(shared.clone());
        shared
    })
    .unwrap_or_else(|_| list.into())
}

#[derive(Deserialize)]
pub(super) struct Text<'a>(#[serde(borrow)] pub(super) Cow<'a, str>);

pub(super) fn pooled<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<str>, D::Error> {
    Ok(intern(&Text::deserialize(d)?.0))
}

pub(super) fn shared_list<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<[Artist]>, D::Error> {
    Ok(intern_list(Vec::deserialize(d)?))
}
