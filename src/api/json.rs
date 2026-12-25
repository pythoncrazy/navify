use std::fmt::Formatter;
use std::mem::replace;

use anyhow::{Result, anyhow};
use serde::Deserializer;
use serde::de::{DeserializeSeed, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value, json};

use super::Data;

pub const PARAGRAPHS: fn(char) -> bool =
    |c| matches!(c, '\u{1c}'..='\u{1e}' | '\u{85}' | '\u{2029}');

fn normalize(value: &mut Value) {
    let map = match value {
        Value::Array(items) => return items.iter_mut().for_each(normalize),
        Value::Object(map) => map,
        Value::String(text) if text.contains(PARAGRAPHS) => {
            *text = text.replace(PARAGRAPHS, " ");
            return;
        }
        _ => return,
    };
    map.retain(|_, v| !v.is_null());
    if let Some(Value::Object(mut roles)) = map.remove("participants") {
        for (role, key) in [("artist", "artists"), ("albumartist", "albumArtists")] {
            map.extend(roles.remove(role).map(|list| (key.to_string(), list)));
        }
    }
    let text = |key| map.get(key).and_then(Value::as_str);
    let artists = map
        .get("artists")
        .filter(|v| v.as_array().is_none_or(|a| !a.is_empty()));
    match (artists, text("artist")) {
        (None, Some(name)) if !name.is_empty() => {
            let id = text("artistId").unwrap_or_default();
            map.insert("artists".into(), json!([{"id": id, "name": name}]));
        }
        (Some(Value::Array(all)), Some(artist)) if all.len() > 1 => {
            let names: Vec<_> = all.iter().filter_map(|a| a["name"].as_str()).collect();
            let separators = ["/", " / ", "; ", ";", " \u{2022} "];
            if separators.iter().any(|s| names.join(s) == artist) {
                map.insert("artist".into(), names.join(", ").into());
            }
        }
        _ => {}
    }
    if let Some(Value::String(status)) = map.remove("explicitStatus") {
        map.insert("explicit".into(), status.starts_with('e').into());
    }
    if let Some(Value::Object(gain)) = map.remove("replayGain") {
        map.extend(gain);
    }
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
    set_cover(map);
    let children = map.iter_mut().filter(|(key, _)| *key != "rules");
    children.for_each(|(_, child)| normalize(child));
}

fn set_cover(map: &mut Map<String, Value>) {
    let text = |key| map.get(key).and_then(Value::as_str);
    let in_album = text("albumId").is_some_and(|id| !id.is_empty());
    let from_song = text("coverArt").is_none_or(|cover| cover.starts_with("mf-"));
    let mut own_cover = map.get("hasCoverArt") != Some(&Value::Bool(false));
    if in_album && from_song && map.get("isDir") != Some(&Value::Bool(true)) {
        if own_cover {
            map.remove("imageHash");
        }
        map.remove("coverArt");
        own_cover = false;
    }
    let owner = if own_cover { "id" } else { "albumId" };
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
    if response["status"] != "failed" {
        return Ok(());
    }
    let code = &error["code"];
    let message = match code.as_u64().unwrap_or_default() {
        40 => "Wrong username or password.",
        41 => "The server does not allow token authentication.",
        50 => "You do not have permission for this action.",
        _ => error["message"].as_str().unwrap_or("Unknown error."),
    };
    let text = format!("The server reported error {code}: {message}");
    Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, text).into())
}

pub fn server_error(text: String) -> String {
    let mut body: Value = serde_json::from_str(&text).unwrap_or_default();
    let status = check_status(&mut take(&mut body, "subsonic-response"));
    status.err().map_or(text, |e| e.to_string())
}

struct Rows<'a, T> {
    path: &'a [&'a str],
    out: &'a mut (Value, Vec<T>),
    status: &'a mut Value,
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
        let mut found = false;
        while let Some(key) = map.next_key::<String>()? {
            if key == *field {
                if replace(&mut found, true) {
                    return Err(A::Error::custom("The server repeated a field."));
                }
                let (path, out, status) = (rest, &mut *self.out, &mut *self.status);
                map.next_value_seed(Rows { path, out, status })?;
            } else if rest.is_empty() {
                self.out.0[key] = map.next_value()?;
            } else if rest.len() == 1 && matches!(key.as_str(), "status" | "error") {
                self.status[key] = map.next_value()?;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        match rest.len() {
            2 if !found => Err(A::Error::custom("The server response is missing.")),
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
        while let Some(mut row) = seq.next_element()? {
            normalize(&mut row);
            let row = serde_json::from_value(row);
            self.out.1.push(row.map_err(A::Error::custom)?);
        }
        Ok(())
    }
}

fn unexpected(e: serde_json::Error) -> anyhow::Error {
    anyhow!("The server returned an unexpected response: {e}")
}

pub(super) fn rows<T: Data>(body: &[u8], path: &[&str]) -> Result<(Value, Vec<T>)> {
    let mut de = serde_json::Deserializer::from_slice(body);
    let (mut found, mut status) = ((Value::Null, Vec::new()), Value::Null);
    let (out, status) = (&mut found, &mut status);
    let read = Rows { path, out, status }.deserialize(&mut de);
    check_status(status)?;
    read.and_then(|()| de.end()).map_err(unexpected)?;
    Ok(found)
}

pub fn parse<T: Data>(mut value: Value) -> Result<T> {
    normalize(&mut value);
    let value = serde_json::from_value::<Option<T>>(value).map_err(unexpected)?;
    Ok(value.unwrap_or_default())
}

pub(super) fn take(value: &mut Value, key: &str) -> Value {
    value.get_mut(key).map(Value::take).unwrap_or_default()
}
