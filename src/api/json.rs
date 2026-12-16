use anyhow::{Result, anyhow, ensure};
use serde::de::Error as _;
use serde_json::{Value, json};

use super::Data;

fn normalize(v: &mut Value) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(normalize),
        Value::Object(m) => {
            m.retain(|_, v| !v.is_null());
            if let Some(Value::Object(mut p)) = m.remove("participants") {
                for (role, key) in [("artist", "artists"), ("albumartist", "albumArtists")] {
                    m.extend(p.remove(role).map(|l| (key.to_string(), l)));
                }
            }
            if !m.contains_key("artists")
                && let (Some(id), Some(name)) = (m.get("artistId"), m.get("artist"))
                && id.is_string()
                && name.is_string()
            {
                m.insert("artists".into(), json!([{"id": id, "name": name}]));
            }
            if let (Some(Value::Array(all)), Some(Value::String(text))) =
                (m.get("artists"), m.get("artist"))
                && all.len() > 1
            {
                let names: Vec<_> = all.iter().filter_map(|a| a["name"].as_str()).collect();
                let joined = |s: &&str| names.join(s) == *text;
                if ["/", " / ", "; ", ";", " \u{2022} "].iter().any(joined) {
                    m.insert("artist".into(), names.join(", ").into());
                }
            }
            if let Some(Value::String(s)) = m.remove("explicitStatus") {
                m.insert("explicit".into(), s.starts_with('e').into());
            }
            if let Some(Value::Object(rg)) = m.remove("replayGain") {
                m.extend(rg);
            }
            let tags = m.get("tags").and_then(|t| t.get("releasetype")).cloned();
            let mbz = m.get("mbzAlbumType").and_then(Value::as_str).map(|t| {
                let types = t.split(['/', ';', ',']);
                types.map(|x| Value::from(x.trim())).collect()
            });
            if let Some(t) = tags.or(mbz).filter(|_| !m.contains_key("releaseTypes")) {
                m.insert("releaseTypes".into(), t);
            }
            let tags = m.get("tags").and_then(|t| t.get("recordlabel")).cloned();
            let named = m.remove("recordLabels").and_then(|v| match v {
                Value::Array(a) => Some(a.iter().filter_map(|l| l.get("name").cloned()).collect()),
                _ => None,
            });
            m.extend(tags.or(named).map(|l| ("labels".to_string(), l)));
            if let Some(Value::Object(d)) = m.get("releaseDate") {
                let n = |k| d.get(k).and_then(Value::as_u64).unwrap_or_default();
                let parts = [n("year"), n("month"), n("day")];
                let parts = parts.iter().take_while(|&&v| v > 0).enumerate();
                let parts = parts.map(|(i, v)| format!("{v:0w$}", w = [4, 2][i.min(1)]));
                let date = parts.collect::<Vec<_>>().join("-");
                m.insert("releaseDate".into(), date.into());
            }
            if let Some(s) = m.get_mut("starred").filter(|s| !s.is_boolean()) {
                let at = std::mem::replace(s, s.as_str().is_some_and(|s| !s.is_empty()).into());
                m.entry("starredAt").or_insert(at);
            }
            if let Some(Value::Array(lines)) = m.get_mut("line") {
                for l in lines.iter_mut().filter(|l| l.is_object()) {
                    *l = json!([l["start"], l["value"].as_str().unwrap_or_default()]);
                }
            }
            if m.contains_key("streamUrl")
                && let Some(n) = m.remove("name")
            {
                m.extend([("title".into(), n), ("cover".into(), "".into())]);
            }
            let album = m
                .get("albumId")
                .and_then(Value::as_str)
                .is_some_and(|a| !a.is_empty());
            let nd = m.get("coverArt").and_then(Value::as_str);
            let nd = nd.is_none_or(|c| c.starts_with("mf-"));
            if album && nd && m.get("isDir") != Some(&true.into()) {
                if m.insert("hasCoverArt".into(), false.into()) != Some(false.into()) {
                    m.remove("imageHash");
                }
                m.remove("coverArt");
            }
            let has = m.get("hasCoverArt") != Some(&false.into());
            let id = m.get(["albumId", "id"][usize::from(has)]).cloned();
            let (id, hash) = (id.filter(Value::is_string), m.remove("imageHash"));
            let id = id.filter(|_| !m.contains_key("cover"));
            if let Some(c) = m.remove("coverArt").filter(|c| c != "").or(id) {
                let nd = |c: &str| {
                    let (k, rest) = c.split_once('-')?;
                    if k == "dc" {
                        return rest.split(':').next().map(Value::from);
                    }
                    let (id, h) = rest.rsplit_once('_')?;
                    matches!(k, "al" | "ar" | "mf" | "pl").then(|| format!("{id}#{h}").into())
                };
                let c = match (c.as_str(), hash.as_ref().and_then(Value::as_str)) {
                    (Some(c), Some(h)) => format!("{c}#{h}").into(),
                    (Some(c), None) => nd(c).unwrap_or_else(|| c.into()),
                    _ => c,
                };
                m.insert("cover".into(), c);
            }
            for (key, child) in m {
                if key != "rules" && matches!(child, Value::Array(_) | Value::Object(_)) {
                    normalize(child);
                }
            }
        }
        _ => {}
    }
}

pub(super) fn failed(v: &mut Value) -> Result<()> {
    let e = take(v, "error");
    let msg = match e["code"].as_u64().unwrap_or_default() {
        40 => "Wrong username or password.",
        41 => "The server does not allow token authentication.",
        50 => "You do not have permission for this action.",
        _ => e["message"].as_str().unwrap_or("Unknown error."),
    };
    ensure!(
        v["status"] != "failed",
        "The server reported error {}: {msg}",
        e["code"]
    );
    Ok(())
}

struct Rows<'a, T>(&'a [&'a str], &'a mut Value, &'a mut Vec<T>);

impl<'de, T: Data> serde::de::DeserializeSeed<'de> for Rows<'_, T> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de, T: Data> serde::de::Visitor<'de> for Rows<'_, T> {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(if self.0.is_empty() {
            "a list"
        } else {
            "an object"
        })
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let [field, rest @ ..] = self.0 else {
            return Err(A::Error::custom("Expected a list."));
        };
        let mut response = Value::Null;
        let mut found = false;
        while let Some(k) = map.next_key::<String>()? {
            if k == *field {
                if found {
                    return Err(A::Error::custom("The server repeated a field."));
                }
                found = true;
                map.next_value_seed(Rows(rest, &mut *self.1, &mut *self.2))?;
            } else if rest.is_empty() {
                self.1[k] = map.next_value()?;
            } else if rest.len() == 1 && matches!(k.as_str(), "status" | "error") {
                response[k] = map.next_value()?;
            } else {
                map.next_value::<serde::de::IgnoredAny>()?;
            }
        }
        if rest.len() == 2 && !found {
            return Err(A::Error::custom("The server response is missing."));
        }
        if rest.len() == 1 {
            failed(&mut response).map_err(A::Error::custom)?;
        }
        Ok(())
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<(), E> {
        if self.0.len() > 1 {
            return Err(E::custom("Expected a server response."));
        }
        Ok(())
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        if !self.0.is_empty() {
            return Err(A::Error::custom("Expected an object."));
        }
        while let Some(mut v) = seq.next_element::<Value>()? {
            normalize(&mut v);
            self.2
                .push(serde_json::from_value(v).map_err(A::Error::custom)?);
        }
        Ok(())
    }
}

pub(super) fn rows<T: Data>(body: &[u8], path: &[&str]) -> Result<(Value, Vec<T>)> {
    let mut de = serde_json::Deserializer::from_slice(body);
    let (mut meta, mut list) = (Value::Null, Vec::new());
    let read = serde::de::DeserializeSeed::deserialize(Rows(path, &mut meta, &mut list), &mut de);
    read.and_then(|()| de.end())
        .map_err(|e| anyhow!("The server returned an unexpected response: {e}"))?;
    Ok((meta, list))
}

pub fn parse<T: Data>(mut v: Value) -> Result<T> {
    normalize(&mut v);
    let e = |e| anyhow!("The server returned an unexpected response: {e}");
    let v = serde_json::from_value::<Option<T>>(v).map_err(e)?;
    Ok(v.unwrap_or_default())
}

pub(super) fn take(v: &mut Value, k: &str) -> Value {
    v.get_mut(k).map(Value::take).unwrap_or_default()
}
