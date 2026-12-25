use std::borrow::Cow;
use std::cell::RefCell;
use std::sync::Arc;

use hashbrown::HashSet;
use serde::{Deserialize, Deserializer};

use super::Artist;

#[derive(Default)]
pub(crate) struct Pool {
    strings: HashSet<Arc<str>>,
    lists: HashSet<Arc<[Artist]>>,
}

tokio::task_local! { pub(crate) static POOL: RefCell<Pool>; }

pub(super) fn intern(s: &str) -> Arc<str> {
    let shared = |pool: &RefCell<Pool>| {
        let strings = &mut pool.borrow_mut().strings;
        strings.get_or_insert_with(s, |s| s.into()).clone()
    };
    POOL.try_with(shared).unwrap_or_else(|_| s.into())
}

pub(super) fn intern_round(cover: &str) -> Arc<str> {
    match cover.is_empty() || cover.starts_with("o:") {
        true => intern(cover),
        false => intern(&format!("o:{cover}")),
    }
}

pub(super) fn intern_list(list: Vec<Artist>) -> Arc<[Artist]> {
    let list: Arc<[Artist]> = list.into();
    let share = |pool: &RefCell<Pool>| pool.borrow_mut().lists.get_or_insert(list.clone()).clone();
    POOL.try_with(share).unwrap_or(list)
}

#[derive(Deserialize)]
struct Text<'a>(#[serde(borrow)] Cow<'a, str>);

pub(super) fn text<'de, D: Deserializer<'de>, T: From<Cow<'de, str>>>(d: D) -> Result<T, D::Error> {
    Ok(Text::deserialize(d)?.0.into())
}

pub(super) fn pooled<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<str>, D::Error> {
    Ok(intern(&Text::deserialize(d)?.0))
}

pub(super) fn round_cover<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<str>, D::Error> {
    Ok(intern_round(&Text::deserialize(d)?.0))
}

pub(super) fn shared_list<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<[Artist]>, D::Error> {
    Ok(intern_list(Vec::deserialize(d)?))
}
