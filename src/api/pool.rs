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
    Ok(if cover.is_empty() || cover.starts_with("o:") {
        intern(&cover)
    } else {
        intern(&format!("o:{cover}"))
    })
}

pub(super) fn shared_list<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<[Artist]>, D::Error> {
    let list = Vec::<Artist>::deserialize(d)?;
    let known = POOL.try_with(|pool| pool.borrow().lists.get(&list[..]).cloned());
    let Ok(known) = known else {
        return Ok(list.into());
    };
    Ok(known.unwrap_or_else(|| {
        let list: Arc<[Artist]> = list.into();
        POOL.with(|pool| pool.borrow_mut().lists.insert(list.clone()));
        list
    }))
}
