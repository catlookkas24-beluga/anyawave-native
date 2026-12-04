//! Helpers shared by the plugins: HTTP, URL parsing, scraping.
use serde_json::{json, Value};
use std::time::Duration;

pub struct Meta {
    pub identifier: String,
    pub title: String,
    pub author: String,
    pub length_ms: u64,
    /// public link of the original item (what clients show)
    pub uri: String,
    pub artwork: Option<String>,
    pub isrc: Option<String>,
}

/// A Lavalink track whose audio will be matched on SoundCloud when it is played.
pub fn meta_track(src: &'static str, m: &Meta) -> Value {
    let play = super::resolve::play_url(src, &m.title, &m.author, m.length_ms);
    let info = json!({
        "identifier": m.identifier, "isSeekable": true, "author": m.author, "length": m.length_ms,
        "isStream": false, "position": 0, "title": m.title, "uri": m.uri,
        "artworkUrl": m.artwork, "isrc": m.isrc, "sourceName": src,
        "aw": {"src": src, "play": play, "via": "soundcloud"}
    });
    crate::make_track(info, json!({}))
}

/// URL without query string / fragment: safe to put in an error message (queries can carry keys and tokens)
pub fn short_url(u: &str) -> &str {
    u.split(|c| c == '?' || c == '#').next().unwrap_or(u)
}

/// GET as text. Tries up to 3 times on network errors, HTTP 429 and 5xx (short pauses); other HTTP errors fail at once.
/// Error messages never contain the query string.
pub fn get(a: &ureq::Agent, url: &str, headers: &[(&str, &str)]) -> Result<String, String> {
    for attempt in 0..3u64 {
        let mut req = a.get(url);
        for (k, v) in headers {
            req = req.set(k, v);
        }
        let err = match req.call() {
            Ok(r) => return r.into_string().map_err(|e| e.to_string()),
            Err(ureq::Error::Status(c, _)) => {
                let m = format!("GET {}: HTTP {c}", short_url(url));
                if !(c == 429 || c >= 500) { return Err(m); }
                m
            }
            Err(ureq::Error::Transport(t)) => format!("GET {}: {}", short_url(url), t.kind()),
        };
        if attempt == 2 { return Err(err); }
        std::thread::sleep(Duration::from_millis(300 * (attempt + 1)));
    }
    Err(format!("GET {}: no attempt was made", short_url(url)))
}

pub fn get_json(a: &ureq::Agent, url: &str) -> Result<Value, String> {
    let t = get(a, url, &[])?;
    serde_json::from_str(&t).map_err(|e| format!("json: {e}"))
}

pub fn query_param(url: &str, key: &str) -> Option<String> {
    let q = url.split('#').next()?.split_once('?')?.1;
    for kv in q.split('&') {
        if let Some((k, v)) = kv.split_once('=') {
            if k == key { return Some(v.to_string()); }
        }
    }
    None
}

/// path part of a URL split on '/', without empty parts
pub fn path_segments(url: &str) -> Vec<String> {
    let s = url.trim();
    let s = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://")).unwrap_or(s);
    let path = match s.split_once('/') { Some((_, p)) => p, None => "" };
    let path = path.split(|c: char| c == '?' || c == '#').next().unwrap_or("");
    path.split('/').filter(|x| !x.is_empty()).map(|x| x.to_string()).collect()
}

/// "3:45" / "1:02:03" -> ms (0 when it is not a clock)
pub fn clock_ms(s: &str) -> u64 {
    let mut total = 0u64;
    for p in s.trim().split(':') {
        match p.trim().parse::<u64>() {
            Ok(n) => total = total * 60 + n,
            Err(_) => return 0,
        }
    }
    total * 1000
}

/// the first JSON value that follows `marker` in `html` (e.g. "ytInitialData = ")
pub fn json_after(html: &str, marker: &str) -> Option<Value> {
    let i = html.find(marker)?;
    let rest = html.get(i + marker.len()..)?.trim_start();
    serde_json::Deserializer::from_str(rest).into_iter::<Value>().next()?.ok()
}

/// every value stored under `key`, anywhere in `v` (depth-first), up to `limit`
pub fn collect_key(v: &Value, key: &str, out: &mut Vec<Value>, limit: usize) {
    if out.len() >= limit { return; }
    match v {
        Value::Object(m) => {
            for (k, c) in m {
                if k == key {
                    if out.len() < limit { out.push(c.clone()); }
                } else {
                    collect_key(c, key, out, limit);
                }
                if out.len() >= limit { return; }
            }
        }
        Value::Array(a) => {
            for c in a {
                collect_key(c, key, out, limit);
                if out.len() >= limit { return; }
            }
        }
        _ => {}
    }
}

/// YouTube-style text object: {"simpleText": ".."} or {"runs": [{"text": ".."}]}
pub fn text_of(v: &Value) -> String {
    if let Some(s) = v["simpleText"].as_str() { return s.to_string(); }
    if let Some(r) = v["runs"].as_array() {
        return r.iter().filter_map(|x| x["text"].as_str()).collect::<Vec<_>>().join("");
    }
    v.as_str().unwrap_or("").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_url_drops_the_query() {
        assert_eq!(short_url("https://x.example/a/b?key=SECRET&q=1#frag"), "https://x.example/a/b");
        assert_eq!(short_url("https://x.example/a"), "https://x.example/a");
    }
}
