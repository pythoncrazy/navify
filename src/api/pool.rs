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

fn intern(s: &str) -> Arc<str> {
    let shared = |pool: &RefCell<Pool>| {
        let strings = &mut pool.borrow_mut().strings;
        strings.get_or_insert_with(s, |s| s.into()).clone()
    };
    POOL.try_with(shared).unwrap_or_else(|_| s.into())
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
    let Text(cover) = Text::deserialize(d)?;
    Ok(match cover.is_empty() || cover.starts_with("o:") {
        true => intern(&cover),
        false => intern(&format!("o:{cover}")),
    })
}

pub(super) fn shared_list<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<[Artist]>, D::Error> {
    let list: Arc<[Artist]> = Vec::deserialize(d)?.into();
    let share = |pool: &RefCell<Pool>| pool.borrow_mut().lists.get_or_insert(list.clone()).clone();
    Ok(POOL.try_with(share).unwrap_or(list))
}
