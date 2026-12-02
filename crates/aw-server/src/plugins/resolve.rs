//! Finds the SoundCloud track that best matches (title, artist, length) of a metadata-only track.
//! Runs on the producer thread right before playback (blocking), so the result never expires.
use aw_engine::sources::soundcloud::{self as sc, ScTrack};
use base64::{engine::general_purpose::STANDARD_NO_PAD as B64, Engine};
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Mutex};

pub const PREFIX: &str = "aw-resolve:";
static CACHE: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

/// hidden play URL stored inside the track
pub fn play_url(src: &str, title: &str, author: &str, len_ms: u64) -> String {
    let j = json!({"s": src, "t": title, "a": author, "d": len_ms});
    format!("{PREFIX}{}", B64.encode(j.to_string()))
}

/// engine hook: Some(..) when `u` is one of our tokens, None for every other URL
pub fn resolve_play_url(u: &str) -> Option<Result<String, String>> {
    let rest = u.strip_prefix(PREFIX)?;
    if let Ok(g) = CACHE.lock() {
        if let Some(hit) = g.as_ref().and_then(|m| m.get(rest)) { return Some(Ok(hit.clone())); }
    }
    let r = decode_and_find(rest);
    if let Ok(url) = &r {
        if let Ok(mut g) = CACHE.lock() {
            let m = g.get_or_insert_with(HashMap::new);
            if m.len() >= 500 { m.clear(); }
            m.insert(rest.to_string(), url.clone());
        }
    }
    Some(r)
}

fn decode_and_find(token: &str) -> Result<String, String> {
    let bytes = B64.decode(token).map_err(|e| format!("bad resolve token: {e}"))?;
    let j: Value = serde_json::from_slice(&bytes).map_err(|e| format!("bad resolve token: {e}"))?;
    let title = j["t"].as_str().unwrap_or("");
    if title.is_empty() { return Err("resolve: track has no title".into()); }
    find_soundcloud(j["s"].as_str().unwrap_or(""), title, j["a"].as_str().unwrap_or(""), j["d"].as_u64().unwrap_or(0))
}

const NOISE: [&str; 13] = ["official", "video", "audio", "lyric", "visualizer", "mv", "m/v", "hd", "hq", "4k", "explicit", "clip", "music"];
const BAD: [&str; 12] = ["remix", "cover", "karaoke", "instrumental", "sped up", "slowed", "nightcore", "8d", "reverb", "bass boosted", "mashup", "live"];

/// drops "(Official Video)", "[Lyrics]", ... but keeps "(feat. X)", "(Remix)"
fn strip_noise(s: &str) -> String {
    let mut out = String::new();
    let mut grp = String::new();
    let mut open: Option<char> = None;
    for ch in s.chars() {
        match (open, ch) {
            (None, '(') | (None, '[') => { open = Some(ch); grp.clear(); }
            (Some(o), c) if (o == '(' && c == ')') || (o == '[' && c == ']') => {
                let g = grp.to_lowercase();
                if !NOISE.iter().any(|n| g.contains(n)) { out.push(o); out.push_str(&grp); out.push(c); }
                open = None;
            }
            (Some(_), c) => grp.push(c),
            (None, c) => out.push(c),
        }
    }
    if let Some(o) = open { out.push(o); out.push_str(&grp); }
    out.trim().to_string()
}

fn clean_artist(a: &str) -> String {
    let mut s = a.trim().to_string();
    for suf in [" - Topic", "VEVO", "Official", " Official"] {
        if let Some(x) = s.strip_suffix(suf) { s = x.trim().to_string(); }
    }
    s
}

fn norm(s: &str) -> String {
    s.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect::<String>()
        .split_whitespace().collect::<Vec<_>>().join(" ")
}

fn score(c: &ScTrack, song: &str, artist: &str, full: &str, len_ms: u64) -> i32 {
    let ct = norm(&c.title);
    let ca = norm(&c.author);
    let song_n = norm(song);
    let art_n = norm(artist);
    let mut s = 0i32;
    if !song_n.is_empty() {
        if ct.contains(&song_n) {
            s += 40;
        } else {
            let toks: Vec<&str> = song_n.split(' ').collect();
            let hit = toks.iter().filter(|t| ct.split(' ').any(|w| w == **t)).count();
            s += (30 * hit / toks.len().max(1)) as i32;
        }
    }
    if !art_n.is_empty() && (ca.contains(&art_n) || ct.contains(&art_n)) { s += 25; }
    if len_ms > 0 && c.duration_ms > 0 {
        let d = len_ms.abs_diff(c.duration_ms);
        s += if d <= 3_000 { 30 } else if d <= 8_000 { 20 } else if d <= 20_000 { 8 } else if d > 60_000 { -20 } else { 0 };
    }
    if c.preview_only { s -= 60; }
    for w in BAD {
        if ct.contains(w) && !full.contains(w) { s -= 35; }
    }
    s
}

fn find_soundcloud(src: &str, title: &str, author: &str, len_ms: u64) -> Result<String, String> {
    let t_clean = strip_noise(title);
    let a_clean = clean_artist(author);
    // YouTube titles are often "Artist - Song"; for other sources the title is just the song
    let (artist, song) = match (src == "youtube", t_clean.split_once(" - ")) {
        (true, Some((a, s))) => (a.trim().to_string(), s.trim().to_string()),
        _ => (a_clean, t_clean.clone()),
    };
    let full = norm(&format!("{title} {author}"));
    let q = if artist.is_empty() { song.clone() } else { format!("{artist} {song}") };

    // FIX: only consider candidates that actually have a playable (non-DRM) stream, and look at more
    // results because some are filtered out. Before, the best-scoring track could be an encrypted-only
    // upload -> "soundcloud: no MP3 stream" at playback time.
    let mut cands = sc::search_streamable(&q, 20)?;
    if cands.is_empty() && !artist.is_empty() { cands = sc::search_streamable(&song, 20)?; }
    let best = cands.iter().map(|c| (score(c, &song, &artist, &full, len_ms), c)).max_by_key(|(s, _)| *s);
    match best {
        Some((s, c)) if s >= 25 => Ok(c.permalink.clone()),
        _ => Err(format!("no playable SoundCloud match found for \"{q}\"")),
    }
}
