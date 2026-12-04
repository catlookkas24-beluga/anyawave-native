//! Plugin system. A plugin turns an identifier (link or "prefix:query") into Lavalink tracks.
//!
//!   soundcloud   stream + metadata   (always on: it is the audio source for the other plugins)
//!   youtube      metadata            (video / playlist links, ytsearch:)   -> audio is matched on SoundCloud
//!   spotify      metadata            (track / album / playlist / artist links) -> audio is matched on SoundCloud
//!   applemusic   metadata            (song / album / playlist links, amsearch:) -> audio is matched on SoundCloud
//!
//! Metadata-only plugins never download audio from their own service. Each track keeps the ORIGINAL title, artist,
//! cover art and link, and carries a hidden "play" URL (`aw-resolve:...`). When the player opens the track, the engine
//! calls `resolve::resolve_play_url`, which finds the best audio match at that moment (so nothing expires):
//! SoundCloud first, then Audius (see resolve.rs).
//!
//! Add a plugin: create `plugins/<name>.rs` with a struct that implements `Plugin`, add `mod <name>;` below and one
//! line in `init()`. Nothing else in the server changes.
//!
//! Settings: AW_PLUGINS=youtube,spotify,applemusic (default: all three; soundcloud is always on).
//!           AW_PLUGIN_CACHE_SECONDS=300 (how long a successful load is reused; 0 = off)
//!           AW_AUDIO_FALLBACK=off (turn the Audius fallback off)
//! Plugin code must never panic: the release build uses panic = "abort", so a panic would stop the whole server.
use crate::bootlog;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

mod applemusic;
mod resolve;
mod soundcloud;
mod spotify;
mod util;
mod youtube;

pub enum Loaded {
    Track(Value),
    Playlist { name: String, tracks: Vec<Value> },
    Search(Vec<Value>),
    Empty,
}

pub trait Plugin: Send + Sync {
    fn name(&self) -> &'static str;
    fn describes(&self) -> &'static str;
    /// value of `info.sourceName` for its tracks
    fn source_name(&self) -> &'static str;
    /// cheap check, no network
    fn handles(&self, id: &str) -> bool;
    /// blocking (network): runs on the blocking pool
    fn load(&self, id: &str) -> Result<Loaded, String>;
}

static REG: OnceLock<Vec<Box<dyn Plugin>>> = OnceLock::new();

fn registry() -> &'static [Box<dyn Plugin>] {
    REG.get().map(|v| v.as_slice()).unwrap_or(&[])
}

// ------------------------------------------------------------------ load cache
// The same link or search is often asked many times in a row (several servers, retries, queue refills).
// Only successful answers are kept; errors and "empty" are never cached.
static CACHE: Mutex<Option<HashMap<String, (Instant, Value)>>> = Mutex::new(None);
const CACHE_DEFAULT_SECS: u64 = 300;
const CACHE_MAX: usize = 200;

/// Err(raw value) when AW_PLUGIN_CACHE_SECONDS is set but is not a number
fn cache_ttl_from_env() -> Result<Duration, String> {
    match std::env::var("AW_PLUGIN_CACHE_SECONDS") {
        Err(_) => Ok(Duration::from_secs(CACHE_DEFAULT_SECS)),
        Ok(v) => v.trim().parse::<u64>().map(Duration::from_secs).map_err(|_| v),
    }
}

fn cache_ttl() -> Duration {
    static TTL: OnceLock<Duration> = OnceLock::new();
    *TTL.get_or_init(|| cache_ttl_from_env().unwrap_or(Duration::from_secs(CACHE_DEFAULT_SECS)))
}

fn cache_get(id: &str) -> Option<Value> {
    let ttl = cache_ttl();
    if ttl.is_zero() { return None; }
    let g = CACHE.lock().ok()?;
    let (t, v) = g.as_ref()?.get(id)?;
    if t.elapsed() < ttl { Some(v.clone()) } else { None }
}

fn cache_put(id: &str, v: &Value) {
    let ttl = cache_ttl();
    if ttl.is_zero() { return; }
    if let Ok(mut g) = CACHE.lock() {
        let m = g.get_or_insert_with(HashMap::new);
        if m.len() >= CACHE_MAX { m.retain(|_, (t, _)| t.elapsed() < ttl); }
        if m.len() >= CACHE_MAX { m.clear(); }
        m.insert(id.to_string(), (Instant::now(), v.clone()));
    }
}

/// Build the plugin list, print it, and install the audio resolver hook into the engine.
pub fn init() {
    let want: Vec<String> = match std::env::var("AW_PLUGINS") {
        Ok(v) if !v.trim().is_empty() => v.split(',').map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()).collect(),
        _ => vec!["youtube".into(), "spotify".into(), "applemusic".into()],
    };
    let mut reg: Vec<Box<dyn Plugin>> = vec![Box::new(soundcloud::SoundCloud)];
    let mut seen: Vec<String> = Vec::new();
    for w in &want {
        if seen.contains(w) { continue; }
        seen.push(w.clone());
        match w.as_str() {
            "youtube" => reg.push(Box::new(youtube::YouTube)),
            "spotify" => reg.push(Box::new(spotify::Spotify)),
            "applemusic" | "apple" | "apple-music" => reg.push(Box::new(applemusic::AppleMusic)),
            "soundcloud" => {}
            other => bootlog::warn("Plugin (AW_PLUGINS)", &format!("unknown plugin '{other}' ignored")),
        }
    }
    for p in &reg {
        bootlog::ok(&format!("Plugin: {}", p.name()), p.describes());
    }
    bootlog::ok("Audio matching", &resolve::describe());
    match cache_ttl_from_env() {
        Ok(d) if d.is_zero() => bootlog::ok("Load cache (AW_PLUGIN_CACHE_SECONDS)", "off"),
        Ok(d) => bootlog::ok("Load cache (AW_PLUGIN_CACHE_SECONDS)", &format!("{} s", d.as_secs())),
        Err(v) => bootlog::warn("Load cache (AW_PLUGIN_CACHE_SECONDS)", &format!("invalid value '{v}', using default: {CACHE_DEFAULT_SECS} s")),
    }
    let _ = REG.set(reg);
    aw_engine::sources::set_url_resolver(resolve::resolve_play_url);
}

/// Lavalink loadtracks answer for `id`, or None when no plugin handles it (the old code path then runs).
pub fn load(id: &str) -> Option<Value> {
    let p = registry().iter().find(|p| p.handles(id))?;
    if let Some(hit) = cache_get(id) { return Some(hit); }
    let out = match p.load(id) {
        Ok(Loaded::Track(t)) => json!({"loadType":"track","data":t}),
        Ok(Loaded::Playlist { name, tracks }) => json!({"loadType":"playlist","data":{
            "info":{"name":name,"selectedTrack":-1},"pluginInfo":{},"tracks":tracks}}),
        Ok(Loaded::Search(v)) if !v.is_empty() => json!({"loadType":"search","data":v}),
        Ok(_) => json!({"loadType":"empty","data":{}}),
        Err(e) => crate::load_error(e),
    };
    if matches!(out["loadType"].as_str(), Some("track") | Some("playlist") | Some("search")) { cache_put(id, &out); }
    Some(out)
}

/// for /v4/info "plugins"
pub fn describe() -> Value {
    Value::Array(registry().iter().map(|p| json!({"name":p.name(),"version":env!("CARGO_PKG_VERSION"),"description":p.describes()})).collect())
}

/// for /v4/info "sourceManagers"
pub fn source_managers() -> Value {
    let mut v: Vec<&str> = vec!["http"];
    for p in registry() {
        let s = p.source_name();
        if !v.contains(&s) { v.push(s); }
    }
    json!(v)
}

/// The URL the engine should really open for a decoded track `info` (hidden `aw.play`, else the public `uri`).
pub fn play_url(info: &Value) -> String {
    info["aw"]["play"].as_str().or_else(|| info["uri"].as_str()).unwrap_or("").to_string()
}

/// Same, from a track object that has `encoded` (the hidden part only lives inside `encoded`).
pub fn play_url_of_track(track: &Value) -> String {
    let info = track["encoded"].as_str()
        .and_then(|e| B64.decode(e.as_bytes()).ok())
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    match info {
        Some(i) => play_url(&i),
        None => track["info"]["uri"].as_str().unwrap_or("").to_string(),
    }
}
