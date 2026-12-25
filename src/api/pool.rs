use std::{borrow::Cow, cell::RefCell, sync::Arc};

use hashbrown::HashSet;
use serde::{Deserialize, Deserializer};

use super::Artist;

#[derive(Default)]
pub(crate) struct Pool(HashSet<Arc<str>>, HashSet<Arc<[Artist]>>);

tokio::task_local! { pub(crate) static POOL: RefCell<Pool>; }

pub(super) fn intern(s: &str) -> Arc<str> {
    POOL.try_with(|p| p.borrow_mut().0.get_or_insert_with(s, |s| s.into()).clone())
        .unwrap_or_else(|_| s.into())
}

pub(super) fn intern_round(cover: &str) -> Arc<str> {
    match cover.is_empty() || cover.starts_with("o:") {
        true => intern(cover),
        false => intern(&format!("o:{cover}")),
    }
}

pub(super) fn intern_list(list: Vec<Artist>) -> Arc<[Artist]> {
    let list: Arc<[Artist]> = list.into();
    POOL.try_with(|p| p.borrow_mut().1.get_or_insert(list.clone()).clone())
        .unwrap_or(list)
}

#[derive(Deserialize)]
pub(super) struct Text<'a>(#[serde(borrow)] pub(super) Cow<'a, str>);

pub(super) fn pooled<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<str>, D::Error> {
    Ok(intern(&Text::deserialize(d)?.0))
}

pub(super) fn shared_list<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<[Artist]>, D::Error> {
    Ok(intern_list(Vec::deserialize(d)?))
}
