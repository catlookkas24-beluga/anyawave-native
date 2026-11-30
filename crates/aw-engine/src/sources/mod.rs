//! Plugin system. A plugin turns an identifier (link or "prefix:query") into Lavalink tracks.
//!
//!   soundcloud   stream + metadata   (always on: it is the audio source for the other plugins)
//!   youtube      metadata            (video / playlist links, ytsearch:)   -> audio is matched on SoundCloud
//!   spotify      metadata            (track / album / playlist / artist links) -> audio is matched on SoundCloud
//!   applemusic   metadata            (song / album / playlist links, amsearch:) -> audio is matched on SoundCloud
//!
//! Metadata-only plugins never download audio from their own service. Each track keeps the ORIGINAL title, artist,
//! cover art and link, and carries a hidden "play" URL (`aw-resolve:...`). When the player opens the track, the engine
//! calls `resolve::resolve_play_url`, which finds the best SoundCloud match at that moment (so nothing expires).
//!
//! Add a plugin: create `plugins/<name>.rs` with a struct that implements `Plugin`, add `mod <name>;` below and one
//! line in `init()`. Nothing else in the server changes.
//!
//! Settings: AW_PLUGINS=youtube,spotify,applemusic (default: all three; soundcloud is always on).
//! Plugin code must never panic: the release build uses panic = "abort", so a panic would stop the whole server.
use crate::bootlog;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde_json::{json, Value};
use std::sync::OnceLock;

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
    let _ = REG.set(reg);
    aw_engine::sources::set_url_resolver(resolve::resolve_play_url);
}

/// Lavalink loadtracks answer for `id`, or None when no plugin handles it (the old code path then runs).
pub fn load(id: &str) -> Option<Value> {
    let p = registry().iter().find(|p| p.handles(id))?;
    Some(match p.load(id) {
        Ok(Loaded::Track(t)) => json!({"loadType":"track","data":t}),
        Ok(Loaded::Playlist { name, tracks }) => json!({"loadType":"playlist","data":{
            "info":{"name":name,"selectedTrack":-1},"pluginInfo":{},"tracks":tracks}}),
        Ok(Loaded::Search(v)) if !v.is_empty() => json!({"loadType":"search","data":v}),
        Ok(_) => json!({"loadType":"empty","data":{}}),
        Err(e) => crate::load_error(e),
    })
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
