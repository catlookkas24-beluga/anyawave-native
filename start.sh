#!/usr/bin/env bash
# AnyaWave launcher: reads application.yml, exports the settings
# as environment variables, then starts aw-server.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
cd "$HERE"
CONFIG="${AW_CONFIG:-$HERE/application.yml}"

if [ -n "${AW_BIN:-}" ]; then BIN="$AW_BIN"
elif [ -x "$HERE/aw-server" ]; then BIN="$HERE/aw-server"
elif command -v aw-server >/dev/null 2>&1; then BIN="$(command -v aw-server)"
else
  echo "[FAIL] aw-server binary not found." >&2
  echo "       How to fix: run ./install.sh first." >&2
  exit 1
fi

# Real environment variables win over the file.
set_default() {
  if [ -z "${!1+x}" ]; then export "$1=$2"; fi
}

read -r -d '' AWK_PROG <<'AWK' || true
{ sub(/\r$/, "") }
/^[ \t]*(#.*)?$/ { next }
/^[^ \t#][^:]*:[ \t]*(#.*)?$/ { sec=$0; sub(/[ \t]*:.*/, "", sec); next }
/^[ \t]+[^ \t#][^:]*:/ {
  line=$0
  sub(/^[ \t]+/, "", line)
  key=line; sub(/[ \t]*:.*/, "", key)
  val=line; sub(/^[^:]*:[ \t]*/, "", val)
  if (substr(val,1,1)=="'") {
    val=substr(val,2); i=index(val,"'"); if (i>0) val=substr(val,1,i-1)
  } else if (substr(val,1,1)=="\"") {
    val=substr(val,2); i=index(val,"\""); if (i>0) val=substr(val,1,i-1)
  } else {
    sub(/[ \t]+#.*$/, "", val); sub(/[ \t]+$/, "", val)
  }
  print sec "." key "\t" val
}
AWK

if [ -f "$CONFIG" ]; then
  while IFS=$'\t' read -r key val; do
    [ -n "${val:-}" ] || continue
    case "$key" in
      server.port)            set_default PORT "$val" ;;
      anyawave.password_hash) set_default AW_PASSWORD_HASH "$val" ;;
      anyawave.pepper)        set_default AW_PEPPER "$val" ;;
      anyawave.hifi_max)      set_default AW_HIFI_MAX "$val" ;;
      anyawave.plugins)       set_default AW_PLUGINS "$val" ;;
      anyawave.apple_country) set_default AW_APPLE_COUNTRY "$val" ;;
      env.*)                  set_default "${key#env.}" "$val" ;;
    esac
  done < <(awk "$AWK_PROG" "$CONFIG")
  echo "[ OK ] Config loaded: $CONFIG"
else
  echo "[WARN] Config file not found: $CONFIG (using environment variables only)"
fi

exec "$BIN" "$@"
