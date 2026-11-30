# AnyaWave Update summary 30/11/26
1. Password hashing upgraded to Argon2id

	•	auth.rs now stores only an Argon2id hash (PHC string, random salt inside) in AW_PASSWORD_HASH. It replaces the old HMAC-SHA256 digest.
	•	AW_PEPPER is now optional. If set (16+ characters), it is used as the Argon2 secret input. If unset, the hash is a plain Argon2id hash.
	•	Defaults for new hashes: 64 MiB memory, 3 iterations, parallelism 1. At startup, hashes that are not argon2id, or that are too weak (under 19 MiB or 2 iterations), are rejected.
	•	Generate a hash with: printf '%s' 'PASSWORD' | aw-server --make-hash (add AW_PEPPER=... in front to use a pepper). Passwords must be at least 20 characters.
	•	--make-digest was removed. AW_PASSWORD_DIGEST is ignored with a warning.
	•	Speed: the first correct login runs Argon2id once. After that the server uses an in-memory, randomly keyed HMAC check, so later requests are instant and wrong passwords are rejected without running Argon2.
	•	The pepper used to create the hash must match the one at runtime. Adding, removing or changing AW_PEPPER later makes every login fail, so create a new hash.

2. Safe startup

	•	The server refuses to start if AW_PASSWORD_HASH is missing or invalid, or if AW_PEPPER is set but shorter than 16 characters. There is no default password.
	•	All problems are reported together, and no audio threads or network port are opened before the checks pass.

3. Readable startup log (new bootlog.rs)

	•	A plain English checklist with [ OK ], [WARN] and [FAIL] lines. Each [FAIL] line includes a "How to fix" hint.
	•	It shows the hash parameters, the pepper status and the time of one Argon2 check on this machine. Secrets are never printed.
	•	It also reports the hi-fi stream limit (AW_HIFI_MAX), audio shards and the listening address. A port bind failure now gives a clear message instead of a panic.

Files changed: crates/aw-server/Cargo.toml (added argon2, getrandom), src/auth.rs, src/bootlog.rs (new), src/main.rs (mod bootlog; and a new main()).
Status: untested.
4. Plugin system (no core restructure)
	•	New plugins folder: crates/aw-server/src/plugins/ (mod.rs, util.rs, resolve.rs, soundcloud.rs, youtube.rs, spotify.rs, applemusic.rs).
	•	Each plugin is one file. Add a new one by creating a file and adding one line in plugins/mod.rs.
	•	AW_PLUGINS sets which plugins load (default: youtube, spotify, applemusic). SoundCloud is always on.
	•	Startup log shows each loaded plugin as [ OK ] Plugin: <name>.

5. Plugins
	•	SoundCloud: audio stream and metadata (links, playlists, scsearch:).
	•	YouTube: metadata only (videos, playlists, ytsearch:). Reads public pages, no API key.
	•	Spotify: metadata only (track, album, playlist, artist links). Reads the public embed page, no API key. Playlists and albums return about the first 50 tracks. spsearch: is not supported.
	•	Apple Music: metadata only (songs, albums, playlists, amsearch:). Uses the public iTunes lookup/search API. AW_APPLE_COUNTRY sets the storefront (default: us).

6. How metadata-only tracks play
	•	Each track keeps its original title, artist, cover and link.
	•	A hidden token is stored inside the track. When playback starts, the engine finds the best SoundCloud match (title, artist, length) and plays that audio.
	•	Matches are cached in memory (up to 500 entries).
7. Engine and server changes
	•	aw-engine/src/sources/mod.rs: adds a URL resolver hook and open_url().
	•	aw-server/src/main.rs: loads plugins at startup, uses them in loadtracks, decodetrack and playback, and reports them in /v4/info.
	•	aw-server/src/xfade.rs: updated to use the new track handoff events.
	•	aw-server/Cargo.toml: adds ureq.

8. Build fix
	•	Build failed because the plugin mod.rs was copied over aw-engine/src/sources/mod.rs. Restored the correct engine file.
	•	Build now passes.

Known limits / not yet tested live
	•	YouTube and Spotify use unofficial page reading. They can break when the site layout changes, and Render's IP may be blocked.
	•	SoundCloud matching can pick the wrong version (remixes, same-name songs).
	•	Full-length playback depends on SoundCloud having the full track. Preview-only results play 30 seconds.
	•	Spotify search is not available.

Status: builds on Render. Live plugin testing pending.
