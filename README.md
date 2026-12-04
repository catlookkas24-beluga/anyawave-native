# AnyaWave Update summary 04/12/26

Great, the build passed. Here is the summary in English, ready to paste into the README.

**1. Voice 4006 fix** (`aw-voice/src/connection.rs`)
- The old code stripped the port from the voice endpoint, so the socket went to port 443 and was closed with 4006 on every identify.
- The port is now kept (e.g. `:2096`), and an empty endpoint is checked before connecting.

**2. SoundCloud and HLS** (`aw-engine/src/sources/`)
- `soundcloud.rs`: only playable streams are chosen (MP3, or AAC over HLS). `audio/mpegurl` and DRM streams (`*-encrypted-hls`) are skipped. Errors say why, and client_id and tokens never appear in messages.
- `fmp4.rs` (new): converts fragmented MP4 AAC-LC into ADTS so symphonia can read it. Includes unit tests.
- `hls.rs`: uses the fMP4 converter for `#EXT-X-MAP` streams, refuses encrypted playlists, and retries a failed request once.
- `mod.rs`: registers `fmp4` and the resolver hook.

**3. Metadata track matching** (`aw-server/src/plugins/`)
- `resolve.rs`: cleans titles (removes "Official Video", channel names, `feat.`), tries several search phrasings, falls back to Audius (turn off with `AW_AUDIO_FALLBACK=off`), remembers misses for 5 minutes, and has an 8-second search budget.
- `util.rs`: HTTP retries up to 3 times on network errors, 429 and 5xx; error messages contain no query strings.
- `mod.rs`: load cache for successful results (`AW_PLUGIN_CACHE_SECONDS`, default 300), a 30-second load deadline (`AW_PLUGIN_TIMEOUT_SECONDS`), a parallel-load cap of 16 (`AW_PLUGIN_MAX_PARALLEL`), and identifier checks (over 2,000 characters or control characters are rejected). Includes unit tests.
- `applemusic.rs`: rebuilds the playlist URL from validated path parts only, keeps partial playlist results when one lookup batch fails, falls back to `us` for an invalid `AW_APPLE_COUNTRY`. Includes unit tests.

**4. Server** (`aw-server/src/main.rs`, `Cargo.toml`)
- `API_VERSION` is `4.2.0` in `/version` and `/v4/info`.
- `/health` returns `ok` without login.
- Graceful shutdown on SIGTERM and Ctrl-C: stops tracks and closes all voice connections before exit (adds tokio's `signal` feature).
- `AW_MAX_PLAYERS` caps new players; existing players keep working.
- `/v4/stats` reports real memory usage on Linux.
- `/debug/sc` shows which step of a SoundCloud resolve fails.
- HLS segment requests retry once on network errors, 429 and 5xx.

**5. CI** (`.github/workflows/ci.yml`, new)
- Every push and pull request runs `cargo check --workspace --all-targets` and `cargo test --workspace`.

**Upload order**
1. Engine: `fmp4.rs` (new), `soundcloud.rs`, `hls.rs` (update-4 version), `sources/mod.rs`
2. Voice: `connection.rs`
3. Plugins: `resolve.rs`, `util.rs`, then `mod.rs` (update-5 version, which includes update-3)
4. `applemusic.rs`
5. Server: `main.rs`, `aw-server/Cargo.toml`
6. `.github/workflows/ci.yml`

**Not changed:** `youtube.rs` and `spotify.rs`.

**Not verified yet**
- Audius playback against live servers.
- AAC decoding in Rust against real SoundCloud streams.
- YouTube and Spotify metadata, which read public web pages rather than official APIs.
- Plugin unit tests were written but have not been run on this machine.
