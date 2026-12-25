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
        Value::String(s) if s.contains(PARAGRAPHS) => return *s = s.replace(PARAGRAPHS, " "),
        _ => return,
    };
    fn text<'a>(m: &'a Map<String, Value>, k: &str) -> Option<&'a str> {
        m.get(k).and_then(Value::as_str)
    }
    map.retain(|_, v| !v.is_null());
    let is_dir = map.get("isDir") == Some(&Value::Bool(true));
    if !is_dir {
        if let Some(Value::Object(mut roles)) = map.remove("participants") {
            for (role, key) in [("artist", "artists"), ("albumartist", "albumArtists")] {
                map.extend(roles.remove(role).map(|list| (key.to_string(), list)));
            }
        }
        let artists = map
            .get("artists")
            .filter(|v| !matches!(v, Value::Array(a) if a.is_empty()));
        match (artists, text(map, "artist")) {
            (None, Some(name)) if !name.is_empty() => {
                let id = text(map, "artistId").unwrap_or_default();
                map.insert("artists".into(), json!([{"id": id, "name": name}]));
            }
            (Some(Value::Array(all)), Some(artist)) if all.len() > 1 => {
                let names = || all.iter().filter_map(|a| a["name"].as_str());
                let same = |sep| {
                    names().enumerate().try_fold(artist, |r, (i, n)| match i {
                        0 => r.strip_prefix(n),
                        _ => r.strip_prefix(sep)?.strip_prefix(n),
                    }) == Some("")
                };
                if ["/", " / ", "; ", ";", " \u{2022} "].into_iter().any(same) {
                    let joined = names().collect::<Vec<_>>().join(", ");
                    map.insert("artist".into(), joined.into());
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
        let mut tags = map.remove("tags").unwrap_or_default();
        let types = tags.get_mut("releasetype").map(Value::take).or_else(|| {
            let types = text(map, "mbzAlbumType")?.split(['/', ';', ',']);
            Some(types.map(|t| Value::from(t.trim())).collect())
        });
        if let Some(types) = types {
            map.entry("releaseTypes").or_insert(types);
        }
        let labels = tags.get_mut("recordlabel").map(Value::take).or_else(|| {
            let list = map.remove("recordLabels")?;
            let list = list.as_array()?.iter();
            Some(list.filter_map(|l| l.get("name").cloned()).collect())
        });
        map.extend(labels.map(|l| ("labels".to_string(), l)));
        if let Some(Value::Object(date)) = map.get("releaseDate") {
            let part = |(k, w)| Some(format!("{:0w$}", date.get(k)?.as_u64().filter(|&n| n > 0)?));
            let ymd = [("year", 4), ("month", 2), ("day", 2)].into_iter();
            let known: Vec<_> = ymd.map_while(part).collect();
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
    }
    let album = text(map, "albumId").is_some_and(|s| !s.is_empty())
        && text(map, "coverArt").is_none_or(|c| c.starts_with("mf-"))
        && !is_dir;
    let own = map.get("hasCoverArt") != Some(&Value::Bool(false));
    let hash = map.remove("imageHash").filter(|_| !(album && own));
    let art = map.remove("coverArt").filter(|c| !album && c != "");
    let owner = if own && !album { "id" } else { "albumId" };
    let id = (!map.contains_key("cover")).then(|| text(map, owner));
    let id = id.flatten().map(Value::from);
    if let Some(cover) = art.or(id) {
        let new = match (cover.as_str(), hash.as_ref().and_then(Value::as_str)) {
            (Some(i), Some(h)) => Some(format!("{i}#{h}").into()),
            (Some(i), None) => match i.split_once('-') {
                Some(("dc", r)) => r.split(':').next().map(Value::from),
                Some(("al" | "ar" | "mf" | "pl", r)) => {
                    r.rsplit_once('_').map(|(i, h)| format!("{i}#{h}").into())
                }
                _ => None,
            },
            _ => None,
        };
        map.insert("cover".into(), new.unwrap_or(cover));
    }
    let children = map.iter_mut().filter(|(key, _)| *key != "rules");
    children.for_each(|(_, child)| normalize(child));
}

pub(super) fn check_status(response: &Value) -> Result<()> {
    if response["status"] != "failed" {
        return Ok(());
    }
    let (error, code) = (&response["error"], &response["error"]["code"]);
    let message = match code.as_u64() {
        Some(40) => "Wrong username or password.",
        Some(41) => "The server does not allow token authentication.",
        Some(50) => "You do not have permission for this action.",
        _ => error["message"].as_str().unwrap_or("Unknown error."),
    };
    let text = format!("The server reported error {code}: {message}");
    Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, text).into())
}

pub fn server_error(text: String) -> String {
    let body: Value = serde_json::from_str(&text).unwrap_or_default();
    let status = check_status(&body["subsonic-response"]);
    status.err().map_or(text, |e| e.to_string())
}

struct Rows<'a, T>(&'a [&'a str], &'a mut (Value, Vec<T>), &'a mut Value);

impl<'de, T: Data> DeserializeSeed<'de> for Rows<'_, T> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de, T: Data> Visitor<'de> for Rows<'_, T> {
    type Value = ();

    fn expecting(&self, f: &mut Formatter) -> std::fmt::Result {
        f.write_str(["an object", "a list"][usize::from(self.0.is_empty())])
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let [field, rest @ ..] = self.0 else {
            return Err(A::Error::custom("Expected a list."));
        };
        let mut found = false;
        while let Some(key) = map.next_key::<String>()? {
            match (key == *field, rest.len()) {
                (true, _) if replace(&mut found, true) => {
                    return Err(A::Error::custom("The server repeated a field."));
                }
                (true, _) => map.next_value_seed(Rows(rest, &mut *self.1, &mut *self.2))?,
                (_, 0) => self.1.0[key] = map.next_value()?,
                (_, 1) if matches!(key.as_str(), "status" | "error") => {
                    self.2[key] = map.next_value()?;
                }
                _ => _ = map.next_value::<IgnoredAny>()?,
            }
        }
        if rest.len() == 2 && !found {
            return Err(A::Error::custom("The server response is missing."));
        }
        Ok(())
    }

    fn visit_unit<E: Error>(self) -> Result<(), E> {
        (self.0.len() < 2)
            .then_some(())
            .ok_or_else(|| E::custom("Expected a server response."))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        if !self.0.is_empty() {
            return Err(A::Error::custom("Expected an object."));
        }
        while let Some(mut row) = seq.next_element()? {
            normalize(&mut row);
            let row = serde_json::from_value(row);
            self.1.1.push(row.map_err(A::Error::custom)?);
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
    let read = Rows(path, &mut found, &mut status).deserialize(&mut de);
    check_status(&status)?;
    read.and_then(|()| de.end()).map_err(unexpected)?;
    found.1.shrink_to_fit();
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
