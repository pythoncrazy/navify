use anyhow::Result;
use serde_json::{Value, json};

use super::library::collect;
use super::{Album, Session, Song, Trio, pooled};

impl Session {
    pub async fn scanned(&self) -> Result<Option<String>> {
        let s: Value = self.get("getScanStatus", (), "/scanStatus").await?;
        Ok((s["scanning"] != true).then(|| s["lastScan"].as_str().unwrap_or_default().into()))
    }

    pub async fn newer(
        &self,
        sort: &str,
        field: &str,
        since: &str,
        fresh: bool,
    ) -> Result<(String, Vec<Value>)> {
        let (mut rows, mut step, after) = (Vec::new(), 1, since.trim_end_matches('Z'));
        let newer = |r: &Value| {
            r[field]
                .as_str()
                .is_some_and(|s| s.trim_end_matches('Z') > after)
        };
        loop {
            let start = rows.len();
            let q = json!({"_sort": sort, "_order": "DESC", "_start": start, "_end": start + step});
            let (page, total) = self.nd::<Value>("song", q).await?;
            let more = match total {
                0 => page.len() == step,
                _ => !page.is_empty() && start + page.len() < total,
            };
            let full = more && page.iter().all(newer);
            rows.extend(page.into_iter().take_while(newer));
            if fresh || !full {
                break;
            }
            step = if step == 1 { 20 } else { (step * 2).min(500) };
        }
        let mark = rows.first().and_then(|r| r[field].as_str());
        Ok((mark.unwrap_or(since).to_owned(), rows))
    }

    pub async fn lyrics_page(&self, start: usize, n: usize) -> Result<(Vec<String>, usize, usize)> {
        let q = json!({"_sort": "id", "_order": "ASC", "_start": start, "_end": start + n});
        let (rows, total) = self.nd::<super::json::LyricsRow>("song", q).await?;
        let mark = |c| matches!(c, '\t' | '\x1f') || super::PARAGRAPHS(c);
        let (mut raw, mut folded, mut out) = (String::new(), String::new(), String::new());
        let lines = rows.iter().filter_map(|row| {
            let id = row.id.as_deref()?;
            let all: Vec<Value> = serde_json::from_str(row.lyrics.as_deref()?).ok()?;
            raw.clear();
            out.clear();
            for part in &all {
                let off = i128::from(part["offset"].as_i64().unwrap_or(0));
                for line in part["line"].as_array().into_iter().flatten() {
                    let ms = line["start"]
                        .as_i64()
                        .map(|m| (i128::from(m) - off).max(0).to_string());
                    let ms = ms.as_deref().unwrap_or("");
                    for text in line["value"].as_str().unwrap_or_default().lines() {
                        let text = text.replace(mark, " ");
                        if !text.trim().is_empty() {
                            let sep = ["\x1f", ""][usize::from(out.is_empty())];
                            out.extend([sep, ms, "\x1e", text.trim()]);
                            raw.extend([text.trim(), " "]);
                        }
                    }
                }
            }
            super::fold_into(&mut folded, &raw);
            (!folded.is_empty()).then(|| format!("{id}\t{folded}\t{out}"))
        });
        Ok((lines.collect(), rows.len(), total))
    }

    pub async fn everything(&self) -> Result<Trio> {
        let album_page = |at, n| async move {
            let q = json!({"type": "alphabeticalByName", "size": n, "offset": at});
            Ok((self.vec("getAlbumList2", q, "albumList2/album").await?, 0))
        };
        let song_page = |at, n| self.search_songs(at, n);
        let albums = collect(0, None, (500, 500), true, album_page, |a: &Album| &a.id);
        let songs = collect(0, None, (1250, 5000), true, song_page, |s: &Song| &s.id);
        let artists = self.grouped_list("getArtists", "artists/index");
        let (ar, (al, _), (so, _)) =
            pooled(async { tokio::try_join!(artists, albums, songs) }).await?;
        Ok((ar, al, so))
    }
}
