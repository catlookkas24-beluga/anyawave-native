# Anya Wave Update summary 30/11/26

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
Status: untested (not compiled or run yet).
