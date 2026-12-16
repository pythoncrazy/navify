use std::borrow::Cow;
use std::cell::RefCell;
use std::hash::BuildHasher;
use std::sync::Arc;

use serde::Deserialize;

use super::Artist;

pub(super) type Pool = (
    hashbrown::HashMap<Arc<str>, ()>,
    hashbrown::HashSet<Arc<[Artist]>>,
);
tokio::task_local! { pub(crate) static POOL: RefCell<Pool>; }

fn intern(s: &str) -> Arc<str> {
    use hashbrown::hash_map::RawEntryMut;
    POOL.try_with(|p| {
        let pool = &mut p.borrow_mut().0;
        let hash = pool.hasher().hash_one(s);
        match pool.raw_entry_mut().from_hash(hash, |id| &**id == s) {
            RawEntryMut::Occupied(entry) => entry.key().clone(),
            RawEntryMut::Vacant(entry) => entry.insert_hashed_nocheck(hash, s.into(), ()).0.clone(),
        }
    })
    .unwrap_or_else(|_| s.into())
}

pub(super) fn tight<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Arc<[Artist]>, D::Error> {
    let v = Vec::<Artist>::deserialize(d)?;
    let old = POOL.try_with(|p| p.borrow().1.get(&v[..]).cloned());
    let Ok(old) = old else { return Ok(v.into()) };
    Ok(old.unwrap_or_else(|| {
        let list: Arc<[Artist]> = v.into();
        POOL.with(|p| p.borrow_mut().1.insert(list.clone()));
        list
    }))
}

#[derive(Deserialize)]
struct Text<'a>(#[serde(borrow)] Cow<'a, str>);

pub(super) fn pooled<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Arc<str>, D::Error> {
    Ok(intern(&Text::deserialize(d)?.0))
}

pub(super) fn text<'de, D: serde::Deserializer<'de>, T: From<Cow<'de, str>>>(
    d: D,
) -> Result<T, D::Error> {
    Ok(Text::deserialize(d)?.0.into())
}

pub(super) fn round<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Arc<str>, D::Error> {
    let Text(s) = Text::deserialize(d)?;
    Ok(if s.is_empty() || s.starts_with("o:") {
        intern(&s)
    } else {
        intern(&format!("o:{s}"))
    })
}
