//! Lavalink password check (Argon2id + pepper).
//!
//! The server never stores the plaintext password. It stores only an Argon2id hash:
//!     AW_PASSWORD_HASH = $argon2id$v=19$m=65536,t=3,p=1$<salt>$<hash>     (PHC string, random salt inside)
//! AW_PEPPER is OPTIONAL. If you set it, it is fed to Argon2 as its "secret" input, so a leaked hash alone
//! (without the pepper) cannot be used to test password guesses offline. If you leave it unset, the hash is
//! a plain standard Argon2id hash (still strong, random salt inside).
//! Lavalink clients still send the password in plaintext over the wire: run the server over HTTPS/WSS.
//!
//! EASIEST SETUP: set nothing. If AW_PASSWORD_HASH is not set, the server makes a random 32-character password
//! on start, prints it once in the log (with a "do not share" warning) and accepts it. It lives only in memory,
//! so after a restart a NEW password is made, unless you copy the printed `$argon2id$...` line into
//! AW_PASSWORD_HASH to keep it.
//!
//! Own password:
//!   printf '%s' '<password>' | aw-server --make-hash                                  (no pepper)
//!   printf '%s' '<password>' | AW_PEPPER=<random, >= 16 chars> aw-server --make-hash   (with pepper)
//!   -> put the printed `$argon2id$...` string in AW_PASSWORD_HASH (wrap it in single quotes in a shell:
//!      it contains `$`), put the same password in your Lavalink client.
//!
//! If AW_PASSWORD_HASH is set but not valid, the server refuses to start (remove it to get an automatic password).
//! The pepper used to create the hash must be used at runtime too: adding, removing or changing
//! AW_PEPPER later invalidates the hash (every login fails), so generate a new hash.
//!
//! Speed: Argon2id is slow on purpose (~100+ ms). The first correct login pays that cost once; the
//! server then remembers a per-process, randomly-keyed HMAC of the correct password in memory, so every
//! later request is checked in microseconds (and wrong passwords are rejected without running Argon2).
use argon2::{password_hash::PasswordHash, Algorithm, Argon2, Params, Version};
use base64::{engine::general_purpose::STANDARD_NO_PAD as B64, Engine};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;
use subtle::ConstantTimeEq;

use crate::bootlog;

type HmacSha256 = Hmac<Sha256>;

const MIN_PEPPER: usize = 16;
const MIN_PASSWORD: usize = 20;
const MAX_PRESENTED: usize = 1024;
const GENERATED_LEN: usize = 32;
const PW_ALPHABET: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

// Parameters used by `--make-hash` (OWASP-style: strong, still fine on a small server).
const HASH_M_KIB: u32 = 65_536; // 64 MiB
const HASH_T: u32 = 3;
const HASH_P: u32 = 1;
const HASH_LEN: usize = 32;
// Floor / ceiling accepted at startup, so a weak or absurd hash is refused with a clear message.
const MIN_M_KIB: u32 = 19_456; // 19 MiB
const MIN_T: u32 = 2;
const MAX_M_KIB: u32 = 1_048_576; // 1 GiB

const FIX_PEPPER: &str = "use a pepper of at least 16 characters, or remove AW_PEPPER entirely (it is optional). \
If you change it, you must create a new hash.";
const FIX_HASH: &str = "delete AW_PASSWORD_HASH and the server makes a password for you (printed once in this log). \
Or create your own hash with: printf '%s' 'YOUR_PASSWORD' | aw-server --make-hash   (add AW_PEPPER=... in front \
if you use a pepper), then put the printed $argon2id$... line in AW_PASSWORD_HASH.";

pub struct HashInfo {
    pub version: u32,
    pub m_kib: u32,
    pub t: u32,
    pub p: u32,
}

pub struct Auth {
    pepper: Vec<u8>, // empty = no pepper
    phc: String,
    session_key: [u8; 32],
    fast: OnceLock<[u8; 32]>,
    slow_gate: Mutex<()>,
}

// ------------------------------------------------------------------ helpers
fn hash_raw(pepper: &[u8], params: Params, version: Version, pw: &[u8], salt: &[u8], out_len: usize) -> Result<Vec<u8>, String> {
    let a = Argon2::new_with_secret(pepper, Algorithm::Argon2id, version, params)
        .map_err(|e| format!("Argon2 setup failed: {e}"))?;
    let mut out = vec![0u8; out_len];
    a.hash_password_into(pw, salt, &mut out).map_err(|e| format!("Argon2 failed: {e}"))?;
    Ok(out)
}

fn fast_digest(key: &[u8], pw: &[u8]) -> [u8; 32] {
    // HMAC accepts keys of any length, so new_from_slice cannot fail here.
    let mut m = HmacSha256::new_from_slice(key).expect("hmac accepts any key length");
    m.update(pw);
    m.finalize().into_bytes().into()
}

/// Run a CPU-heavy closure without stalling the async workers (when inside a multi-thread runtime).
fn run_blocking<T>(f: impl FnOnce() -> T) -> T {
    use tokio::runtime::{Handle, RuntimeFlavor};
    match Handle::try_current() {
        Ok(h) if h.runtime_flavor() == RuntimeFlavor::MultiThread => tokio::task::block_in_place(f),
        _ => f(),
    }
}

fn hash_to_phc(pepper: &[u8], pw: &str) -> Result<String, String> {
    let mut salt = [0u8; 16];
    getrandom::getrandom(&mut salt).map_err(|e| format!("could not get random salt: {e}"))?;
    let params = Params::new(HASH_M_KIB, HASH_T, HASH_P, Some(HASH_LEN)).map_err(|e| format!("bad Argon2 parameters: {e}"))?;
    let out = hash_raw(pepper, params, Version::V0x13, pw.as_bytes(), &salt, HASH_LEN)?;
    Ok(format!("$argon2id$v=19$m={HASH_M_KIB},t={HASH_T},p={HASH_P}${}${}", B64.encode(salt), B64.encode(out)))
}

/// random password from letters and digits (no modulo bias: bytes >= 248 are skipped, 248 = 62 * 4)
fn random_password(len: usize) -> Result<String, String> {
    let mut out = String::with_capacity(len);
    let mut buf = [0u8; 64];
    while out.len() < len {
        getrandom::getrandom(&mut buf).map_err(|e| format!("could not get random bytes: {e}"))?;
        for b in buf {
            if b < 248 && out.len() < len {
                out.push(PW_ALPHABET[(b % 62) as usize] as char);
            }
        }
    }
    Ok(out)
}

/// (password, hash) for the automatic first-start password
fn make_password_and_hash(pepper: &[u8]) -> Result<(String, String), String> {
    let pw = random_password(GENERATED_LEN)?;
    let hash = hash_to_phc(pepper, &pw)?;
    Ok((pw, hash))
}

/// Validate an AW_PASSWORD_HASH value (format, algorithm, strength). Does not need the pepper.
fn inspect(phc: &str) -> Result<HashInfo, String> {
    let ph = PasswordHash::new(phc).map_err(|e| {
        format!("not a valid Argon2 hash ({e}); it must look like $argon2id$v=19$m=...,t=...,p=...$salt$hash")
    })?;
    if ph.algorithm.as_str() != "argon2id" {
        return Err(format!("algorithm is '{}', but it must be argon2id", ph.algorithm));
    }
    if ph.salt.is_none() || ph.hash.is_none() {
        return Err("the hash string is incomplete (salt or hash part is missing)".into());
    }
    let version = Version::try_from(ph.version.unwrap_or(0x13)).map_err(|_| "unsupported Argon2 version".to_string())?;
    let params = Params::try_from(&ph).map_err(|e| format!("invalid Argon2 parameters ({e})"))?;
    if params.m_cost() < MIN_M_KIB {
        return Err(format!("memory cost {} KiB is too weak (minimum {MIN_M_KIB} KiB)", params.m_cost()));
    }
    if params.t_cost() < MIN_T {
        return Err(format!("iteration count {} is too weak (minimum {MIN_T})", params.t_cost()));
    }
    if params.m_cost() > MAX_M_KIB {
        return Err(format!("memory cost {} KiB is above the {MAX_M_KIB} KiB safety limit", params.m_cost()));
    }
    Ok(HashInfo { version: version as u32, m_kib: params.m_cost(), t: params.t_cost(), p: params.p_cost() })
}

impl Auth {
    fn build(pepper: Vec<u8>, phc: String) -> Self {
        let mut session_key = [0u8; 32];
        getrandom::getrandom(&mut session_key).expect("OS random generator unavailable");
        Self { pepper, phc, session_key, fast: OnceLock::new(), slow_gate: Mutex::new(()) }
    }

    fn verify_argon2(&self, pw: &str) -> bool {
        let Ok(ph) = PasswordHash::new(&self.phc) else { return false };
        let (Some(salt), Some(expected)) = (ph.salt, ph.hash) else { return false };
        let Ok(params) = Params::try_from(&ph) else { return false };
        let version = ph.version.and_then(|v| Version::try_from(v).ok()).unwrap_or(Version::V0x13);
        let mut sb = [0u8; 64];
        let Ok(salt_bytes) = salt.decode_b64(&mut sb) else { return false };
        let Ok(out) = hash_raw(&self.pepper, params, version, pw.as_bytes(), salt_bytes, expected.len()) else { return false };
        out.as_slice().ct_eq(expected.as_bytes()).into()
    }

    /// Check a presented password (constant-time compare; Argon2id on the first correct login only).
    pub fn check(&self, presented: &str) -> bool {
        if presented.is_empty() || presented.len() > MAX_PRESENTED {
            return false;
        }
        let f = fast_digest(&self.session_key, presented.as_bytes());
        if let Some(known) = self.fast.get() {
            return f.as_slice().ct_eq(known.as_slice()).into();
        }
        // Slow path (nobody has logged in correctly yet): one Argon2 run at a time.
        let _gate = self.slow_gate.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(known) = self.fast.get() {
            return f.as_slice().ct_eq(known.as_slice()).into();
        }
        if run_blocking(|| self.verify_argon2(presented)) {
            let _ = self.fast.set(f);
            true
        } else {
            false
        }
    }
}

// ------------------------------------------------------------------ startup
/// The box that shows the automatic password (once) in the log.
fn print_generated(pw: &str, hash: &str, with_pepper: bool) {
    println!();
    println!("==============================================================");
    println!(" FIRST START - no password was set, so one was made for you");
    println!();
    println!("   PASSWORD:  {pw}");
    println!();
    println!(" DO NOT SHARE IT. Your bot (Lavalink client) sends this password to connect.");
    println!(" It is shown only once and kept only in memory: after a restart a NEW");
    println!(" password is made. To keep this one, set AW_PASSWORD_HASH to the line below");
    println!(" (the whole line, starting with $argon2id$):");
    println!();
    println!("{hash}");
    if with_pepper {
        println!();
        println!(" Keep AW_PEPPER exactly as it is now: this hash only works with it.");
    }
    println!("==============================================================");
    println!();
}

/// Reads AW_PEPPER and AW_PASSWORD_HASH and prints one readable line for each.
/// No AW_PASSWORD_HASH = a random password is made and printed once.
/// Returns None if anything is invalid; the caller then calls `bootlog::abort_if_failed()`.
pub fn from_env_checked() -> Option<Auth> {
    // Pepper is optional: unset/empty = no pepper. If it is set, it must be long enough.
    let pepper: Option<Vec<u8>> = match std::env::var("AW_PEPPER") {
        Ok(p) if p.chars().count() >= MIN_PEPPER => {
            bootlog::ok("Pepper (AW_PEPPER)", &format!("set, {} characters", p.chars().count()));
            Some(p.into_bytes())
        }
        Ok(p) if !p.is_empty() => {
            bootlog::fail("Pepper (AW_PEPPER)", &format!("too short ({} characters, need {MIN_PEPPER}+)", p.chars().count()), FIX_PEPPER);
            None
        }
        _ => {
            bootlog::warn("Pepper (AW_PEPPER)", "not set (optional): running without a pepper");
            Some(Vec::new())
        }
    };

    // (password, hash) when the server had to make a password itself
    let mut generated: Option<(String, String)> = None;
    let phc = match std::env::var("AW_PASSWORD_HASH") {
        Ok(h) if !h.trim().is_empty() => Some(h.trim().to_string()),
        _ => match &pepper {
            Some(pp) => match make_password_and_hash(pp) {
                Ok((pw, h)) => {
                    bootlog::warn("Password hash (AW_PASSWORD_HASH)", "not set: a password was made for you (see the box below)");
                    generated = Some((pw, h.clone()));
                    Some(h)
                }
                Err(e) => {
                    bootlog::fail("Password hash (AW_PASSWORD_HASH)", &e, FIX_HASH);
                    None
                }
            },
            None => None, // the pepper problem is already reported above
        },
    };

    if std::env::var("AW_PASSWORD_DIGEST").is_ok() {
        bootlog::warn("Old variable (AW_PASSWORD_DIGEST)", "ignored (old HMAC format); you can delete it");
    }

    let info = phc.as_deref().and_then(|h| match inspect(h) {
        Ok(i) => {
            bootlog::ok(
                "Password hash (AW_PASSWORD_HASH)",
                &format!("valid Argon2id (v={}, memory {} MiB, iterations {}, parallelism {})", i.version, i.m_kib / 1024, i.t, i.p),
            );
            Some(i)
        }
        Err(e) => {
            bootlog::fail("Password hash (AW_PASSWORD_HASH)", &e, FIX_HASH);
            None
        }
    });

    let (Some(pepper), Some(phc), Some(_)) = (pepper, phc, info) else { return None };
    let auth = Auth::build(pepper, phc);
    if let Some((pw, _)) = &generated {
        // we know this password already: the first login needs no Argon2 run
        let _ = auth.fast.set(fast_digest(&auth.session_key, pw.as_bytes()));
    }

    // Time one verification so the operator knows what a login costs on this machine.
    let t0 = Instant::now();
    let _ = auth.verify_argon2("startup-self-test");
    let ms = t0.elapsed().as_millis();
    if ms > 1500 {
        bootlog::warn("Password check speed", &format!("{ms} ms per Argon2 run (slow: lower memory/iterations or use a bigger instance)"));
    } else {
        bootlog::ok("Password check speed", &format!("{ms} ms for the first login; later logins are instant"));
    }
    let mode = if auth.pepper.is_empty() { "Argon2id, no pepper" } else { "Argon2id + pepper" };
    bootlog::ok("Authentication", &format!("ready ({mode}; plaintext password is never stored)"));
    if let Some((pw, hash)) = generated {
        print_generated(&pw, &hash, !auth.pepper.is_empty());
    }
    Some(auth)
}

/// Optional pepper for `--make-hash` (same rules as at startup). Empty Vec = no pepper.
fn read_pepper() -> Result<Vec<u8>, String> {
    match std::env::var("AW_PEPPER") {
        Err(_) => Ok(Vec::new()),
        Ok(p) if p.is_empty() => Ok(Vec::new()),
        Ok(p) if p.chars().count() < MIN_PEPPER => Err(format!("AW_PEPPER must be at least {MIN_PEPPER} characters (or leave it unset)")),
        Ok(p) => Ok(p.into_bytes()),
    }
}

/// Hash a password given directly (used by --make-hash and by the AW_SETUP_PASSWORD setup helper).
pub fn make_hash_for(pw: &str) -> Result<String, String> {
    let pepper = read_pepper()?;
    if pw.len() < MIN_PASSWORD {
        return Err(format!("password must be at least {MIN_PASSWORD} characters (use a random one)"));
    }
    hash_to_phc(&pepper, pw)
}

/// `aw-server --make-hash`: reads the password from stdin, prints the value for AW_PASSWORD_HASH.
pub fn make_hash_from_stdin() -> Result<String, String> {
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|e| format!("could not read password from stdin: {e}"))?;
    make_hash_for(line.trim_end_matches(['\r', '\n']))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Tiny parameters so tests run fast (inspect() would reject these as too weak, by design).
    fn phc_fast(pepper: &str, pw: &str) -> String {
        let params = Params::new(8, 1, 1, Some(32)).unwrap();
        let salt = [7u8; 16];
        let out = hash_raw(pepper.as_bytes(), params, Version::V0x13, pw.as_bytes(), &salt, 32).unwrap();
        format!("$argon2id$v=19$m=8,t=1,p=1${}${}", B64.encode(salt), B64.encode(out))
    }

    fn make(pepper: &str, pw: &str) -> Auth {
        Auth::build(pepper.as_bytes().to_vec(), phc_fast(pepper, pw))
    }

    #[test]
    fn accepts_right_password_only() {
        let a = make("0123456789abcdef", "correct horse battery staple!");
        assert!(!a.check("correct horse battery staple?")); // slow path, wrong
        assert!(!a.check(""));
        assert!(a.check("correct horse battery staple!")); // slow path, right -> cached
        assert!(a.check("correct horse battery staple!")); // fast path
        assert!(!a.check("correct horse battery staple?")); // fast path, wrong
    }

    #[test]
    fn different_pepper_rejects() {
        let phc = phc_fast("pepper-one-0123456", "correct horse battery staple!");
        let b = Auth::build(b"pepper-two-0123456".to_vec(), phc);
        assert!(!b.check("correct horse battery staple!"));
    }

    #[test]
    fn works_without_pepper() {
        let a = Auth::build(Vec::new(), phc_fast("", "correct horse battery staple!"));
        assert!(a.check("correct horse battery staple!"));
        assert!(!a.check("correct horse battery staple?"));
        // a hash made with a pepper must not verify without it
        let b = Auth::build(Vec::new(), phc_fast("0123456789abcdef", "correct horse battery staple!"));
        assert!(!b.check("correct horse battery staple!"));
    }

    #[test]
    fn real_parameters_roundtrip() {
        let pepper = b"0123456789abcdef";
        let phc = hash_to_phc(pepper, "correct horse battery staple!").unwrap();
        assert!(phc.starts_with("$argon2id$v=19$m=65536,t=3,p=1$"));
        assert!(inspect(&phc).is_ok());
        let a = Auth::build(pepper.to_vec(), phc);
        assert!(a.check("correct horse battery staple!"));
        assert!(!a.check("nope"));
    }

    #[test]
    fn inspect_rejects_bad_hashes() {
        assert!(inspect("garbage").is_err());
        assert!(inspect("$argon2i$v=19$m=65536,t=3,p=1$c2FsdHNhbHRzYWx0$aGFzaGhhc2hoYXNoaGFzaA").is_err()); // not argon2id
        assert!(inspect(&phc_fast("0123456789abcdef", "x")).is_err()); // too weak
    }

    #[test]
    fn generated_password_works_and_is_random() {
        let (pw, hash) = make_password_and_hash(b"").unwrap();
        assert_eq!(pw.len(), GENERATED_LEN);
        assert!(pw.chars().all(|c| c.is_ascii_alphanumeric()));
        assert!(inspect(&hash).is_ok());
        let a = Auth::build(Vec::new(), hash);
        assert!(a.check(&pw));
        assert!(!a.check("not the generated password at all"));
        let (pw2, _) = make_password_and_hash(b"").unwrap();
        assert_ne!(pw, pw2);
    }
}
