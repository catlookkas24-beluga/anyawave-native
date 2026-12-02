# AnyaWave Update summary 2/12/26
Easy install, auto password, 429 lockout, official + unofficial sources

Install
- install.sh: installs deps, builds aw-server, sets up the config
  (Linux / macOS / WSL2; --service adds a systemd unit)
- start.sh: reads application.yml, exports AW_* variables, starts aw-server
  (real environment variables override the file)
- application.yml: Lavalink-style config for everything below
- Dockerfile.pack + docker-compose.yml: Docker install that uses application.yml
- INSTALL.md: setup guide

Password
- No AW_PASSWORD_HASH set -> the server makes a random 32-character password,
  prints it once ("DO NOT SHARE"), and accepts it
- It lives only in memory; copy the printed hash into AW_PASSWORD_HASH to keep it
- start.sh does the same and saves the hash into application.yml
- Invalid hash still refuses to start (message now says how to fix it)

Wrong-password lock (authguard.rs)
- 5 wrong passwords in 10 min -> HTTP 429 + Retry-After for 5 min,
  doubling on repeats, max 1 h (AW_AUTH_MAX_FAILS, AW_AUTH_LOCK_SECS)
- Counts every 401; success never resets the counter
- /debug/probe and /debug/sc now answer 401 on a wrong key so they are counted
- Client address = last X-Forwarded-For entry, else peer address
