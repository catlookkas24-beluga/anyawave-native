//! Apple Music: metadata only (title, artist, length, cover). Audio is matched on SoundCloud.
//! Songs and albums use Apple's public iTunes lookup/search API (no key). Playlists read the public playlist page,
//! then look every song up through the same API. Search: `amsearch:` (storefront: AW_APPLE_COUNTRY, default us).
use super::util::{get, get_json, meta_track, path_segments, query_param, Meta};
use super::{Loaded, Plugin};
use aw_engine::sources::soundcloud as sc;
use serde_json::Value;
use std::collections::HashMap;

pub struct AppleMusic;

fn is_apple(id: &str) -> bool {
    match sc::host_of(id) {
        Some(h) => h == "music.apple.com" || h == "itunes.apple.com" || h == "embed.music.apple.com",
        None => false,
    }
}

fn numeric(s: &str) -> bool { !s.is_empty() && s.len() <= 20 && s.chars().all(|c| c.is_ascii_digit()) }

fn song_meta(r: &Value) -> Option<Meta> {
    if r["wrapperType"] != "track" || r["kind"] != "song" { return None; }
    let title = r["trackName"].as_str()?.to_string();
    Some(Meta {
        identifier: r["trackId"].as_u64().map(|n| n.to_string()).unwrap_or_default(),
        title,
        author: r["artistName"].as_str().unwrap_or("Unknown").to_string(),
        length_ms: r["trackTimeMillis"].as_u64().unwrap_or(0),
        uri: r["trackViewUrl"].as_str().unwrap_or("").replace("&uo=4", "").replace("?uo=4", ""),
        artwork: r["artworkUrl100"].as_str().map(|s| s.replace("100x100bb", "600x600bb")),
        isrc: None,
    })
}

fn tracks_from(v: &Value) -> Vec<Value> {
    v["results"].as_array().map(|a| a.iter().filter_map(song_meta).map(|m| meta_track("applemusic", &m)).collect()).unwrap_or_default()
}

fn lookup(a: &ureq::Agent, ids: &str, cc: &str, songs: bool) -> Result<Value, String> {
    if !ids.split(',').all(numeric) { return Err("apple music: bad id".into()); }
    let extra = if songs { "&entity=song" } else { "" };
    get_json(a, &format!("https://itunes.apple.com/lookup?id={ids}&country={cc}{extra}"))
}

fn track_by_id(a: &ureq::Agent, id: &str, cc: &str) -> Result<Loaded, String> {
    let v = lookup(a, id, cc, false)?;
    tracks_from(&v).into_iter().next().map(Loaded::Track)
        .ok_or_else(|| format!("apple music: song not found in the '{cc}' storefront"))
}

fn album(a: &ureq::Agent, id: &str, cc: &str) -> Result<Loaded, String> {
    let v = lookup(a, id, cc, true)?;
    let name = v["results"].as_array().and_then(|r| r.first()).and_then(|c| c["collectionName"].as_str()).unwrap_or("Apple Music album").to_string();
    let tracks = tracks_from(&v);
    if tracks.is_empty() { return Err(format!("apple music: album not found in the '{cc}' storefront")); }
    Ok(Loaded::Playlist { name, tracks })
}

/// every <script type="application/ld+json"> block of a page
fn ld_blocks(html: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(i) = rest.find("application/ld+json") {
        let Some(after) = rest.get(i..) else { break };
        let Some(p) = after.find('>') else { break };
        let Some(body) = after.get(p + 1..) else { break };
        let Some(end) = body.find("</script>") else { break };
        if let Some(j) = body.get(..end).and_then(|t| serde_json::from_str::<Value>(t).ok()) { out.push(j); }
        rest = body.get(end..).unwrap_or("");
    }
    out
}

fn playlist(a: &ureq::Agent, page_url: &str, cc: &str) -> Result<Loaded, String> {
    let url = if page_url.starts_with("http") { page_url.to_string() } else { format!("https://{page_url}") };
    let html = get(a, &url, &[("Accept-Language", "en-US,en;q=0.9")])?;
    let block = ld_blocks(&html).into_iter().find(|b| b["@type"] == "MusicPlaylist")
        .ok_or("apple music: playlist page not readable (private playlist or layout changed)")?;
    let name = block["name"].as_str().unwrap_or("Apple Music playlist").to_string();
    let mut ids: Vec<String> = Vec::new();
    for t in block["track"].as_array().cloned().unwrap_or_default().iter().take(100) {
        let Some(u) = t["url"].as_str() else { continue };
        let id = query_param(u, "i").or_else(|| path_segments(u).last().cloned()).unwrap_or_default();
        if numeric(&id) { ids.push(id); }
    }
    if ids.is_empty() { return Err("apple music: no songs found in this playlist page".into()); }
    let mut by_id: HashMap<String, Value> = HashMap::new();
    for chunk in ids.chunks(50) {
        let v = lookup(a, &chunk.join(","), cc, false)?;
        for r in v["results"].as_array().cloned().unwrap_or_default() {
            if let Some(m) = song_meta(&r) { let tv = meta_track("applemusic", &m); by_id.insert(m.identifier.clone(), tv); }
        }
    }
    let tracks: Vec<Value> = ids.iter().filter_map(|i| by_id.get(i).cloned()).collect();
    if tracks.is_empty() { return Err(format!("apple music: songs not found in the '{cc}' storefront")); }
    Ok(Loaded::Playlist { name, tracks })
}

impl Plugin for AppleMusic {
    fn name(&self) -> &'static str { "applemusic" }
    fn describes(&self) -> &'static str { "metadata only (songs, albums, playlists, amsearch:), audio from SoundCloud" }
    fn source_name(&self) -> &'static str { "applemusic" }
    fn handles(&self, id: &str) -> bool { id.starts_with("amsearch:") || is_apple(id) }
    fn load(&self, id: &str) -> Result<Loaded, String> {
        let a = sc::agent();
        if let Some(q) = id.strip_prefix("amsearch:") {
            let q = q.trim();
            if q.is_empty() { return Ok(Loaded::Empty); }
            let cc = std::env::var("AW_APPLE_COUNTRY").unwrap_or_else(|_| "us".into());
            let v = get_json(&a, &format!("https://itunes.apple.com/search?term={}&entity=song&limit=15&country={}", sc::enc(q), sc::enc(&cc)))?;
            return Ok(Loaded::Search(tracks_from(&v)));
        }
        let segs = path_segments(id);
        let pos = segs.iter().position(|s| matches!(s.as_str(), "album" | "song" | "playlist" | "music-video" | "artist"))
            .ok_or("apple music: unsupported link (songs, albums and playlists only)")?;
        let cc = if pos >= 1 && segs[0].len() == 2 && segs[0].chars().all(|c| c.is_ascii_alphabetic()) { segs[0].to_ascii_lowercase() } else { "us".to_string() };
        let last = segs.last().cloned().unwrap_or_default();
        match segs[pos].as_str() {
            "song" => track_by_id(&a, &last, &cc),
            "album" => match query_param(id, "i") {
                Some(t) => track_by_id(&a, &t, &cc),
                None => album(&a, &last, &cc),
            },
            "playlist" => playlist(&a, id, &cc),
            _ => Err("apple music: only songs, albums and playlists are supported".into()),
        }
    }
}
