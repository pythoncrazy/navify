use std::fmt::Formatter;
use std::mem::replace;

use anyhow::{Result, anyhow, ensure};
use serde::Deserializer;
use serde::de::{DeserializeSeed, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value, json};

use super::Data;

type Object = Map<String, Value>;

fn normalize(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(normalize),
        Value::Object(map) => {
            map.retain(|_, v| !v.is_null());
            normalize_artists(map);
            if let Some(Value::String(status)) = map.remove("explicitStatus") {
                map.insert("explicit".into(), status.starts_with('e').into());
            }
            if let Some(Value::Object(gain)) = map.remove("replayGain") {
                map.extend(gain);
            }
            normalize_release(map);
            if let Some(starred) = map.get_mut("starred").filter(|s| !s.is_boolean()) {
                let on = starred.as_str().is_some_and(|at| !at.is_empty());
                let at = replace(starred, on.into());
                map.entry("starredAt").or_insert(at);
            }
            if let Some(Value::Array(lines)) = map.get_mut("line") {
                for line in lines.iter_mut().filter(|l| l.is_object()) {
                    *line = json!([line["start"], line["value"].as_str().unwrap_or_default()]);
                }
            }
            if map.contains_key("streamUrl")
                && let Some(name) = map.remove("name")
            {
                map.extend([("title".into(), name), ("cover".into(), "".into())]);
            }
            normalize_cover(map);
            map.iter_mut()
                .filter(|(key, _)| *key != "rules")
                .for_each(|(_, child)| normalize(child));
        }
        _ => {}
    }
}

fn normalize_artists(map: &mut Object) {
    if let Some(Value::Object(mut roles)) = map.remove("participants") {
        for (role, key) in [("artist", "artists"), ("albumartist", "albumArtists")] {
            map.extend(roles.remove(role).map(|list| (key.to_string(), list)));
        }
    }
    if !map.contains_key("artists")
        && let (Some(id), Some(name)) = (map.get("artistId"), map.get("artist"))
        && id.is_string()
        && name.is_string()
    {
        map.insert("artists".into(), json!([{"id": id, "name": name}]));
    }
    if let (Some(Value::Array(all)), Some(Value::String(text))) =
        (map.get("artists"), map.get("artist"))
        && all.len() > 1
    {
        let names: Vec<_> = all.iter().filter_map(|a| a["name"].as_str()).collect();
        let separators = ["/", " / ", "; ", ";", " \u{2022} "];
        if separators.iter().any(|s| names.join(s) == *text) {
            map.insert("artist".into(), names.join(", ").into());
        }
    }
}

fn normalize_release(map: &mut Object) {
    let tag = |name| map.get("tags").and_then(|tags| tags.get(name)).cloned();
    let (type_tags, label_tags) = (tag("releasetype"), tag("recordlabel"));
    let types = type_tags.or_else(|| {
        let types = map.get("mbzAlbumType")?.as_str()?.split(['/', ';', ',']);
        Some(types.map(|t| Value::from(t.trim())).collect())
    });
    if let Some(types) = types {
        map.entry("releaseTypes").or_insert(types);
    }
    let named = map.remove("recordLabels").and_then(|labels| {
        let labels = labels.as_array()?.iter();
        Some(labels.filter_map(|l| l.get("name").cloned()).collect())
    });
    map.extend(label_tags.or(named).map(|l| ("labels".to_string(), l)));
    if let Some(Value::Object(date)) = map.get("releaseDate") {
        let parts = [("year", 4), ("month", 2), ("day", 2)].map(|(key, width)| {
            let number = date.get(key).and_then(Value::as_u64);
            number.filter(|&n| n > 0).map(|n| format!("{n:0width$}"))
        });
        let known: Vec<_> = parts.into_iter().map_while(|part| part).collect();
        map.insert("releaseDate".into(), known.join("-").into());
    }
}

fn normalize_cover(map: &mut Object) {
    let text = |key| map.get(key).and_then(Value::as_str);
    let in_album = text("albumId").is_some_and(|id| !id.is_empty());
    let from_song = text("coverArt").is_none_or(|cover| cover.starts_with("mf-"));
    if in_album && from_song && map.get("isDir") != Some(&true.into()) {
        if map.insert("hasCoverArt".into(), false.into()) != Some(false.into()) {
            map.remove("imageHash");
        }
        map.remove("coverArt");
    }
    let owner = match map.get("hasCoverArt") == Some(&false.into()) {
        true => "albumId",
        false => "id",
    };
    let id = map.get(owner).filter(|id| id.is_string()).cloned();
    let id = id.filter(|_| !map.contains_key("cover"));
    let hash = map.remove("imageHash");
    let Some(cover) = map.remove("coverArt").filter(|c| c != "").or(id) else {
        return;
    };
    let from_navidrome = |cover: &str| {
        let (kind, rest) = cover.split_once('-')?;
        if kind == "dc" {
            return rest.split(':').next().map(Value::from);
        }
        let (id, hash) = rest.rsplit_once('_')?;
        matches!(kind, "al" | "ar" | "mf" | "pl").then(|| format!("{id}#{hash}").into())
    };
    let cover = match (cover.as_str(), hash.as_ref().and_then(Value::as_str)) {
        (Some(id), Some(hash)) => format!("{id}#{hash}").into(),
        (Some(id), None) => from_navidrome(id).unwrap_or(cover),
        _ => cover,
    };
    map.insert("cover".into(), cover);
}

pub(super) fn check_status(response: &mut Value) -> Result<()> {
    let error = take(response, "error");
    let code = &error["code"];
    let message = match code.as_u64().unwrap_or_default() {
        40 => "Wrong username or password.",
        41 => "The server does not allow token authentication.",
        50 => "You do not have permission for this action.",
        _ => error["message"].as_str().unwrap_or("Unknown error."),
    };
    ensure!(
        response["status"] != "failed",
        "The server reported error {code}: {message}"
    );
    Ok(())
}

struct Rows<'a, T> {
    path: &'a [&'a str],
    meta: &'a mut Value,
    list: &'a mut Vec<T>,
}

impl<'de, T: Data> DeserializeSeed<'de> for Rows<'_, T> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de, T: Data> Visitor<'de> for Rows<'_, T> {
    type Value = ();

    fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
        f.write_str(match self.path {
            [] => "a list",
            _ => "an object",
        })
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let [field, rest @ ..] = self.path else {
            return Err(A::Error::custom("Expected a list."));
        };
        let mut response = Value::Null;
        let mut found = false;
        while let Some(key) = map.next_key::<String>()? {
            if key == *field {
                if replace(&mut found, true) {
                    return Err(A::Error::custom("The server repeated a field."));
                }
                map.next_value_seed(Rows {
                    path: rest,
                    meta: &mut *self.meta,
                    list: &mut *self.list,
                })?;
            } else if rest.is_empty() {
                self.meta[key] = map.next_value()?;
            } else if rest.len() == 1 && matches!(key.as_str(), "status" | "error") {
                response[key] = map.next_value()?;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        match rest.len() {
            2 if !found => Err(A::Error::custom("The server response is missing.")),
            1 => check_status(&mut response).map_err(A::Error::custom),
            _ => Ok(()),
        }
    }

    fn visit_unit<E: Error>(self) -> Result<(), E> {
        match self.path.len() {
            0 | 1 => Ok(()),
            _ => Err(E::custom("Expected a server response.")),
        }
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        if !self.path.is_empty() {
            return Err(A::Error::custom("Expected an object."));
        }
        while let Some(mut row) = seq.next_element::<Value>()? {
            normalize(&mut row);
            let row = serde_json::from_value(row).map_err(A::Error::custom)?;
            self.list.push(row);
        }
        Ok(())
    }
}

fn unexpected(e: serde_json::Error) -> anyhow::Error {
    anyhow!("The server returned an unexpected response: {e}")
}

pub(super) fn rows<T: Data>(body: &[u8], path: &[&str]) -> Result<(Value, Vec<T>)> {
    let mut de = serde_json::Deserializer::from_slice(body);
    let (mut meta, mut list) = (Value::Null, Vec::new());
    let rows = Rows {
        path,
        meta: &mut meta,
        list: &mut list,
    };
    let read = rows.deserialize(&mut de);
    read.and_then(|()| de.end()).map_err(unexpected)?;
    Ok((meta, list))
}

pub fn parse<T: Data>(mut value: Value) -> Result<T> {
    normalize(&mut value);
    let value = serde_json::from_value::<Option<T>>(value).map_err(unexpected)?;
    Ok(value.unwrap_or_default())
}

pub(super) fn take(value: &mut Value, key: &str) -> Value {
    value.get_mut(key).map(Value::take).unwrap_or_default()
}
