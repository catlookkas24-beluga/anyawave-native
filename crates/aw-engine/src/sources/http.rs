//! HTTP source with real seeking: every seek re-opens the stream with a `Range:` request.
//! Servers that ignore Range are still playable, just not seekable.
//!
//! Robustness: a background thread reads the body ahead of the decoder (about 1 MiB), so a short network hiccup
//! no longer drains the audio buffer (= stutter). If the connection breaks or the server cuts the body short, the
//! thread reconnects with `Range: bytes=<position>-` (up to 4 tries with a growing pause) and carries on.
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use symphonia::core::io::MediaSource;

const CHUNK: usize = 32 * 1024;
const AHEAD_CHUNKS: usize = 32;                 // ~1 MiB downloaded in front of the decoder
const WAITS_MS: [u64; 4] = [150, 400, 1000, 2000];

type Body = Box<dyn Read + Send + Sync>;

/// pause before the next try; false = out of tries (or the reader was dropped)
fn wait_retry(fails: &mut usize, stop: &AtomicBool) -> bool {
    if *fails >= WAITS_MS.len() || stop.load(Relaxed) { return false; }
    std::thread::sleep(Duration::from_millis(WAITS_MS[*fails]));
    *fails += 1;
    true
}

fn fetch(agent: &ureq::Agent, url: &str, pos: u64) -> io::Result<Body> {
    let r = agent.get(url).set("Range", &format!("bytes={pos}-")).call()
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?;
    if pos > 0 && r.status() != 206 { return Err(io::Error::new(io::ErrorKind::Other, "range not honoured")); }
    Ok(r.into_reader())
}

/// Receiving end of the background download. (The Receiver sits in a Mutex only because symphonia needs `Sync`.)
struct Ahead {
    rx: Mutex<mpsc::Receiver<io::Result<Vec<u8>>>>,
    stop: Arc<AtomicBool>,
    cur: Vec<u8>,
    off: usize,
    done: bool,
}

impl Drop for Ahead {
    fn drop(&mut self) { self.stop.store(true, Relaxed); }
}

impl Ahead {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.off < self.cur.len() {
                let n = (self.cur.len() - self.off).min(out.len());
                out[..n].copy_from_slice(&self.cur[self.off..self.off + n]);
                self.off += n;
                return Ok(n);
            }
            if self.done || out.is_empty() { return Ok(0); }
            let rx = match self.rx.get_mut() { Ok(r) => r, Err(p) => p.into_inner() };
            match rx.recv() {
                Ok(Ok(chunk)) => { self.cur = chunk; self.off = 0; }
                Ok(Err(e)) => { self.done = true; return Err(e); }
                Err(_) => { self.done = true; return Ok(0); }   // worker finished: end of the stream
            }
        }
    }
}

/// Start the download thread at byte `pos`. `first` = an already open response body for that position.
fn spawn_ahead(agent: ureq::Agent, url: String, len: Option<u64>, seekable: bool, mut pos: u64, first: Option<Body>) -> io::Result<Ahead> {
    let (tx, rx) = mpsc::sync_channel::<io::Result<Vec<u8>>>(AHEAD_CHUNKS);
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    std::thread::Builder::new().name("aw-http".into()).stack_size(512 * 1024).spawn(move || {
        let mut rd: Option<Body> = first;
        let mut fails = 0usize;
        loop {
            if stop2.load(Relaxed) { return; }
            if len.map(|l| pos >= l).unwrap_or(false) { return; }      // every byte delivered
            if rd.is_none() {
                match fetch(&agent, &url, pos) {
                    Ok(r) => rd = Some(r),
                    Err(e) => {
                        if !wait_retry(&mut fails, &stop2) { let _ = tx.send(Err(e)); return; }
                        continue;
                    }
                }
            }
            let mut buf = vec![0u8; CHUNK];
            let res = match rd.as_mut() { Some(r) => r.read(&mut buf), None => continue };
            match res {
                Ok(0) => match len {
                    // the server closed early although we know the total size: reconnect where we stopped
                    Some(l) if pos < l && seekable => {
                        rd = None;
                        if !wait_retry(&mut fails, &stop2) { return; }
                    }
                    _ => return,
                },
                Ok(n) => {
                    fails = 0;
                    pos += n as u64;
                    buf.truncate(n);
                    if tx.send(Ok(buf)).is_err() { return; }           // reader dropped (seek / track change)
                }
                Err(e) => {
                    rd = None;
                    // cannot resume a non-seekable stream; otherwise reconnect
                    if !seekable || !wait_retry(&mut fails, &stop2) { let _ = tx.send(Err(e)); return; }
                }
            }
        }
    })?;
    Ok(Ahead { rx: Mutex::new(rx), stop, cur: Vec::new(), off: 0, done: false })
}

/// first request, with up to 2 retries for network errors, HTTP 429 and 5xx
fn first_request(agent: &ureq::Agent, url: &str) -> Result<ureq::Response, String> {
    let mut fails = 0usize;
    loop {
        match agent.get(url).set("Range", "bytes=0-").call() {
            Ok(r) => return Ok(r),
            Err(e) => {
                let retry = match &e {
                    ureq::Error::Status(c, _) => *c == 429 || *c >= 500,
                    ureq::Error::Transport(_) => true,
                };
                if !retry || fails >= 2 { return Err(format!("http: {e}")); }
                std::thread::sleep(Duration::from_millis(WAITS_MS[fails]));
                fails += 1;
            }
        }
    }
}

pub struct HttpSource {
    agent: ureq::Agent,
    url: String,
    len: Option<u64>,
    seekable: bool,
    pos: u64,
    ahead: Option<Ahead>,
}

impl HttpSource {
    pub fn open(agent: ureq::Agent, url: &str) -> Result<Self, String> {
        let resp = first_request(&agent, url)?;
        let (len, seekable) = if resp.status() == 206 {
            // Content-Range: bytes 0-9/100
            let total = resp.header("Content-Range").and_then(|h| h.rsplit('/').next()).and_then(|t| t.trim().parse::<u64>().ok());
            (total, total.is_some())
        } else {
            (resp.header("Content-Length").and_then(|h| h.trim().parse::<u64>().ok()), false)
        };
        let body = resp.into_reader();
        let ahead = spawn_ahead(agent.clone(), url.to_string(), len, seekable, 0, Some(body))
            .map_err(|e| format!("http: cannot start the download thread: {e}"))?;
        Ok(Self { agent, url: url.to_string(), len, seekable, pos: 0, ahead: Some(ahead) })
    }
}

impl Read for HttpSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.ahead.is_none() {
            if !self.seekable && self.pos > 0 { return Ok(0); }
            if let Some(l) = self.len { if self.pos >= l { return Ok(0); } }
            self.ahead = Some(spawn_ahead(self.agent.clone(), self.url.clone(), self.len, self.seekable, self.pos, None)?);
        }
        let n = match self.ahead.as_mut() { Some(a) => a.read(buf)?, None => 0 };
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for HttpSource {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        if !self.seekable { return Err(io::Error::new(io::ErrorKind::Unsupported, "source is not seekable")); }
        let len = self.len.unwrap_or(0) as i64;
        let target = match to { SeekFrom::Start(p) => p as i64, SeekFrom::Current(d) => self.pos as i64 + d, SeekFrom::End(d) => len + d };
        if target < 0 { return Err(io::Error::new(io::ErrorKind::InvalidInput, "negative seek")); }
        let t = target as u64;
        if t != self.pos { self.ahead = None; self.pos = t; }   // dropping `ahead` stops its download thread
        Ok(self.pos)
    }
}

impl MediaSource for HttpSource {
    fn is_seekable(&self) -> bool { self.seekable }
    fn byte_len(&self) -> Option<u64> { self.len }
}
