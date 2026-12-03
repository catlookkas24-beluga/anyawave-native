//! Minimal HLS (VOD) reader: downloads the segments one after another and presents them as one byte stream.
//! Works for MP3 / ADTS-AAC segments, and for fMP4 AAC (`#EXT-X-MAP`): the fragments are converted to ADTS
//! (see `fmp4.rs`) so symphonia can read them. Encrypted playlists (`#EXT-X-KEY`) are refused.
use super::fmp4;
use std::io::{self, Read};

/// one segment must stay small (a few seconds of audio); this only stops a broken server from filling memory
const MAX_SEGMENT: u64 = 16 * 1024 * 1024;

pub struct HlsReader {
    agent: ureq::Agent,
    segs: Vec<String>,
    idx: usize,
    cur: Option<Box<dyn Read + Send + Sync>>,
    /// AudioSpecificConfig when the segments are fMP4 AAC (then every segment is converted to ADTS)
    asc: Option<[u8; 2]>,
}

fn join(base: &str, rel: &str) -> String {
    if rel.starts_with("http://") || rel.starts_with("https://") { return rel.to_string(); }
    let dir = base.split('?').next().unwrap_or(base);
    match dir.rfind('/') { Some(i) => format!("{}{}", &dir[..=i], rel), None => rel.to_string() }
}

/// value of `URI="..."` in a tag line such as `#EXT-X-MAP:URI="init.mp4"`
fn uri_attr(line: &str) -> Option<String> {
    let i = line.find("URI=\"")? + 5;
    let rest = line.get(i..)?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// the segment/URL without its query string, for error messages (query strings can hold tokens)
fn short(u: &str) -> &str { u.split('?').next().unwrap_or(u) }

fn download(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>, String> {
    let r = agent.get(url).call().map_err(|e| match e {
        ureq::Error::Status(c, _) => format!("hls: HTTP {c} from {}", short(url)),
        ureq::Error::Transport(t) => format!("hls: {} ({})", t.kind(), short(url)),
    })?;
    let mut v = Vec::new();
    r.into_reader().take(MAX_SEGMENT).read_to_end(&mut v).map_err(|e| format!("hls: read failed: {e}"))?;
    Ok(v)
}

impl HlsReader {
    pub fn open(agent: ureq::Agent, playlist_url: &str) -> Result<Self, String> {
        let mut url = playlist_url.to_string();
        let mut text = agent.get(&url).call().map_err(|e| format!("hls playlist: {e}"))?.into_string().map_err(|e| e.to_string())?;
        // master playlist -> follow the first variant
        if text.contains("#EXT-X-STREAM-INF") {
            let lines: Vec<&str> = text.lines().collect();
            let mut variant = None;
            for (i, l) in lines.iter().enumerate() {
                if l.starts_with("#EXT-X-STREAM-INF") { variant = lines.get(i + 1).map(|s| s.trim().to_string()); break; }
            }
            let v = variant.ok_or("hls: empty master playlist")?;
            url = join(&url, &v);
            text = agent.get(&url).call().map_err(|e| format!("hls variant: {e}"))?.into_string().map_err(|e| e.to_string())?;
        }
        // encrypted segments (AES-128, SAMPLE-AES, DRM) are not played
        for l in text.lines() {
            if l.starts_with("#EXT-X-KEY") && !l.contains("METHOD=NONE") {
                return Err("hls: encrypted stream (not supported)".into());
            }
        }
        let mut asc = None;
        if let Some(map_line) = text.lines().find(|l| l.starts_with("#EXT-X-MAP")) {
            let rel = uri_attr(map_line).ok_or("hls: #EXT-X-MAP without URI")?;
            let init = download(&agent, &join(&url, &rel))?;
            asc = Some(fmp4::asc_from_init(&init)?);
        }
        let segs: Vec<String> = text.lines().map(|l| l.trim()).filter(|l| !l.is_empty() && !l.starts_with('#')).map(|l| join(&url, l)).collect();
        if segs.is_empty() { return Err("hls: no segments".into()); }
        Ok(Self { agent, segs, idx: 0, cur: None, asc })
    }
}

impl Read for HlsReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.cur.is_none() {
                if self.idx >= self.segs.len() { return Ok(0); }
                let url = self.segs[self.idx].clone();
                self.idx += 1;
                if let Some(asc) = self.asc {
                    let bytes = download(&self.agent, &url).map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
                    let adts = fmp4::segment_to_adts(&bytes, asc).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                    self.cur = Some(Box::new(io::Cursor::new(adts)));
                } else {
                    let r = self.agent.get(&url).call().map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?;
                    self.cur = Some(Box::new(r.into_reader()));
                }
            }
            let n = match self.cur.as_mut() { Some(c) => c.read(buf)?, None => 0 };
            if n == 0 { self.cur = None; continue; }
            return Ok(n);
        }
    }
}
