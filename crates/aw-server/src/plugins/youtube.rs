//! YouTube: metadata only (title, channel, length, thumbnail). Audio is matched on SoundCloud.
//! Reads the public YouTube pages (no API key). Unofficial: it can break when YouTube changes its pages,
//! and a datacenter IP may be asked to prove it is not a bot (then the oEmbed fallback gives title + channel).
use super::util::{clock_ms, collect_key, get, json_after, meta_track, path_segments, query_param, text_of, Meta};
use super::{Loaded, Plugin};
use aw_engine::sources::soundcloud as sc;
use serde_json::Value;

pub struct YouTube;

const HDRS: [(&str, &str); 2] = [("Accept-Language", "en-US,en;q=0.9"), ("Cookie", "CONSENT=YES+1; SOCS=CAI")];

fn is_yt(id: &str) -> bool {
    match sc::host_of(id) {
        Some(h) => h == "youtu.be" || h == "youtube.com" || h.ends_with(".youtube.com"),
        None => false,
    }
}

fn valid_id(s: &str) -> bool {
    s.len() >= 5 && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn video_id(url: &str) -> Option<String> {
    let host = sc::host_of(url)?;
    let segs = path_segments(url);
    if host == "youtu.be" { return segs.first().cloned(); }
    if let Some(v) = query_param(url, "v") { return Some(v); }
    match segs.as_slice() {
        [kind, id, ..] if matches!(kind.as_str(), "shorts" | "embed" | "live" | "v") => Some(id.clone()),
        _ => None,
    }
}

fn watch_url(id: &str) -> String { format!("https://www.youtube.com/watch?v={id}") }

fn video(a: &ureq::Agent, id: &str) -> Result<Meta, String> {
    let page = get(a, &format!("https://www.youtube.com/watch?v={id}&hl=en"), &HDRS);
    if let Ok(h) = &page {
        if let Some(pr) = json_after(h, "ytInitialPlayerResponse = ") {
            let d = &pr["videoDetails"];
            if let Some(title) = d["title"].as_str() {
                if d["isLive"].as_bool().unwrap_or(false) { return Err("youtube: live streams are not supported".into()); }
                let secs = d["lengthSeconds"].as_str().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                let art = d["thumbnail"]["thumbnails"].as_array()
                    .and_then(|t| t.last())
                    .and_then(|t| t["url"].as_str())
                    .map(|s| s.split('?').next().unwrap_or(s).to_string())
                    .unwrap_or_else(|| format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"));
                return Ok(Meta {
                    identifier: id.into(), title: title.into(),
                    author: d["author"].as_str().unwrap_or("Unknown").into(),
                    length_ms: secs * 1000, uri: watch_url(id), artwork: Some(art), isrc: None,
                });
            }
            if let Some(reason) = pr["playabilityStatus"]["reason"].as_str() { return Err(format!("youtube: {reason}")); }
        }
    }
    // fallback: oEmbed (no length)
    let o = get(a, &format!("https://www.youtube.com/oembed?url=https%3A%2F%2Fwww.youtube.com%2Fwatch%3Fv%3D{id}&format=json"), &[])
        .map_err(|e| format!("youtube: video unavailable ({e})"))?;
    let j: Value = serde_json::from_str(&o).map_err(|e| format!("youtube: oEmbed unreadable ({e})"))?;
    let title = j["title"].as_str().ok_or_else(|| "youtube: video not found or private".to_string())?;
    Ok(Meta {
        identifier: id.into(), title: title.into(),
        author: j["author_name"].as_str().unwrap_or("Unknown").into(),
        length_ms: 0, uri: watch_url(id), artwork: j["thumbnail_url"].as_str().map(|s| s.to_string()), isrc: None,
    })
}

fn playlist(a: &ureq::Agent, list: &str) -> Result<Loaded, String> {
    let html = get(a, &format!("https://www.youtube.com/playlist?list={list}&hl=en"), &HDRS)?;
    let data = json_after(&html, "ytInitialData = ").ok_or("youtube: playlist page not readable (private list or layout changed)")?;
    let mut items = Vec::new();
    collect_key(&data, "playlistVideoRenderer", &mut items, 100);
    let mut tracks: Vec<Value> = Vec::new();
    for it in &items {
        let Some(id) = it["videoId"].as_str() else { continue };
        if !valid_id(id) { continue; }
        let title = text_of(&it["title"]);
        let secs = it["lengthSeconds"].as_str().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        if title.is_empty() || secs == 0 { continue; }
        let author = text_of(&it["shortBylineText"]);
        tracks.push(meta_track("youtube", &Meta {
            identifier: id.into(), title, author: if author.is_empty() { "Unknown".into() } else { author },
            length_ms: secs * 1000, uri: watch_url(id),
            artwork: Some(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")), isrc: None,
        }));
    }
    if tracks.is_empty() { return Err("youtube: empty or unavailable playlist".into()); }
    let name = data["metadata"]["playlistMetadataRenderer"]["title"].as_str().unwrap_or("YouTube playlist").to_string();
    Ok(Loaded::Playlist { name, tracks })
}

fn search(a: &ureq::Agent, q: &str) -> Result<Loaded, String> {
    if q.is_empty() { return Ok(Loaded::Empty); }
    let html = get(a, &format!("https://www.youtube.com/results?search_query={}&sp=EgIQAQ%253D%253D&hl=en", sc::enc(q)), &HDRS)?;
    let data = json_after(&html, "ytInitialData = ").ok_or("youtube: search page not readable (blocked or layout changed)")?;
    let mut items = Vec::new();
    collect_key(&data, "videoRenderer", &mut items, 30);
    let mut out: Vec<Value> = Vec::new();
    for it in &items {
        let Some(id) = it["videoId"].as_str() else { continue };
        if !valid_id(id) { continue; }
        let title = text_of(&it["title"]);
        let ms = clock_ms(&text_of(&it["lengthText"]));
        if title.is_empty() || ms == 0 { continue; }
        let mut author = text_of(&it["ownerText"]);
        if author.is_empty() { author = text_of(&it["longBylineText"]); }
        out.push(meta_track("youtube", &Meta {
            identifier: id.into(), title, author: if author.is_empty() { "Unknown".into() } else { author },
            length_ms: ms, uri: watch_url(id),
            artwork: Some(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")), isrc: None,
        }));
        if out.len() >= 15 { break; }
    }
    Ok(Loaded::Search(out))
}

impl Plugin for YouTube {
    fn name(&self) -> &'static str { "youtube" }
    fn describes(&self) -> &'static str { "metadata only (videos, playlists, ytsearch:), audio from SoundCloud" }
    fn source_name(&self) -> &'static str { "youtube" }
    fn handles(&self, id: &str) -> bool { id.starts_with("ytsearch:") || id.starts_with("ytmsearch:") || is_yt(id) }
    fn load(&self, id: &str) -> Result<Loaded, String> {
        let a = sc::agent();
        if let Some(q) = id.strip_prefix("ytsearch:").or_else(|| id.strip_prefix("ytmsearch:")) {
            return search(&a, q.trim());
        }
        if let Some(v) = video_id(id).filter(|v| valid_id(v)) {
            return video(&a, &v).map(|m| Loaded::Track(meta_track("youtube", &m)));
        }
        if let Some(l) = query_param(id, "list").filter(|l| valid_id(l)) {
            return playlist(&a, &l);
        }
        Err("youtube: unsupported link (videos, playlists and ytsearch: are supported)".into())
    }
}
