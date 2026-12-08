#!/bin/sh
# Renders the deployment's /config.js from the environment when the container
# starts. nginx-unprivileged's /docker-entrypoint.sh runs every executable in
# /docker-entrypoint.d/ before nginx, so a plain `docker run -e ...` points this
# one generic image at its own server, without mounting files or rebuilding.
#
#   PHASE_MULTIPLAYER_SERVER_URL   -> multiplayerServerUrl  (wss://host/ws)
#   PHASE_PREVIEW_SITE_URL         -> previewSiteUrl        (https://preview.host/)
#   PHASE_SUPABASE_URL             -> supabaseUrl           (https://ref.supabase.co)
#   PHASE_SUPABASE_ANON_KEY        -> supabaseAnonKey       (sb_publishable_...)
#
# The two Supabase variables name one project for cloud sync, so set both or
# neither: the client ignores a lone one and keeps its build-time project. That
# project's auth redirect allow-list must include this site's origin. The anon
# key is public by design; Row-Level Security is the access control.
#
# /config.js is served to every visitor, so each Supabase value is written
# only when it matches the shape below, which screens out the listed credential
# formats. It cannot prove an allowed URL path holds no secret: operators must
# supply a public project base URL and a publishable key, and the client still
# checks that the URL is usable. Anything else is left out,
# reported at start by variable name, and the client keeps its build-time
# project:
#   - PHASE_SUPABASE_URL must be a lowercase http:// or https:// URL of a DNS
#     name or IPv4 address, an optional port and an optional path, with no
#     user or password, query or fragment, and nothing that starts like a
#     Supabase key (sb_) or a JWT (eyJ) anywhere in it, so neither a key
#     pasted into or after the URL nor a URL with credentials gets out.
#   - PHASE_SUPABASE_ANON_KEY must be one publishable key in the documented
#     shape, sb_publishable_<22 characters>_<8-character checksum>. A secret key
#     (sb_secret_...), a legacy JWT key of any role, or a value holding more
#     than one key is refused. A deployment still on a legacy anon key serves
#     its own config.js instead: mount it at /tmp/phase-web/config.js and set
#     PHASE_WEB_CONFIG_DIR to another directory, so this script writes there.
#
# Every variable is optional. An unset or empty one leaves its key out, as the
# phase-server chart's ConfigMap does, and the client then keeps its build-time
# default; the client also ignores a value it cannot parse. The default
# nginx.conf serves the result from /tmp/phase-web/config.js. The chart mounts
# its own nginx.conf and config.js, so there this file is written but unused.
#
# PHASE_WEB_CONFIG_DIR moves the output: tests use it, and so does a
# deployment that mounts its own /tmp/phase-web/config.js (the script cannot
# write next to a mounted file).
set -eu

ME=$(basename "$0")
out_dir=${PHASE_WEB_CONFIG_DIR:-/tmp/phase-web}

entrypoint_log() {
  if [ -z "${NGINX_ENTRYPOINT_QUIET_LOGS:-}" ]; then
    echo "$ME: $*"
  fi
}

# A JavaScript string literal holding $1. The value is the operator's, not the
# visitor's, but a stray quote or backslash must still not end the literal early
# and turn the rest of the file into a syntax error that drops every key.
js_string() {
  printf '"%s"' "$(printf '%s' "$1" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g')"
}

# Succeeds when $1 is an http(s) URL made of a host, an optional port and an
# optional path, and nothing else. Narrower than what the client accepts on
# purpose: a value that passes cannot hold credentials (user:password@),
# a query or fragment, or a key pasted into or after the URL. Publishable and
# secret keys start with sb_ and a JWT's header with eyJ; neither occurs in a
# project URL, so either one anywhere refuses the value.
supabase_project_url() {
  case $1 in
    http://* | https://*) ;;
    *) return 1 ;;
  esac
  rest=${1#*://}
  case $rest in *sb_* | *eyJ*) return 1 ;; esac
  authority=${rest%%/*}
  url_path=${rest#"$authority"}
  case $authority in
    *:*)
      host=${authority%:*}
      port=${authority##*:}
      case $port in "" | *[!0-9]*) return 1 ;; esac
      # 0-65535, the range the client's URL parser and the chart's address
      # check accept. Leading zeros are dropped first, so a long run of
      # digits is refused by its length before it can overflow the test.
      port=${port#"${port%%[!0]*}"}
      [ "${#port}" -le 5 ] && [ "${port:-0}" -le 65535 ] || return 1
      ;;
    *) host=$authority ;;
  esac
  case $host in "" | [.-]* | *[!A-Za-z0-9.-]*) return 1 ;; esac
  case $url_path in *[!A-Za-z0-9._~/-]*) return 1 ;; esac
}

# The documented shape of a publishable key: sb_publishable_, 22 random
# characters, an underscore and an 8-character checksum. Its character set is
# not documented, so each position takes a base64url character.
publishable_key_shape=sb_publishable_$(printf '%22s' '' | tr ' ' '?')_$(printf '%8s' '' | tr ' ' '?')

# Succeeds when $1 is exactly one publishable key. The exact length means a
# second key pasted after the first, or an env file's inline comment, cannot
# ride along into the public file.
supabase_publishable_key() {
  # shellcheck disable=SC2254 # the shape is a glob of ? on purpose
  case $1 in
    *[!A-Za-z0-9_-]*) return 1 ;;
    $publishable_key_shape) return 0 ;;
    *) return 1 ;;
  esac
}

newline='
'
carriage_return=$(printf '\r')

mkdir -p "$out_dir"
tmp="$out_dir/config.js.tmp"
set_keys=
{
  echo "// Runtime configuration for this deployment, served at /config.js and read"
  echo "// before the app bundle. Rendered at container start by $ME"
  echo "// from PHASE_* environment variables: set those, not this file."
  echo "window.__PHASE_CONFIG__ = {"
  # <config.js key> <environment variable>, one pair per line.
  while read -r key var; do
    eval "value=\${$var:-}"
    [ -n "$value" ] || continue
    case $value in
      *"$newline"* | *"$carriage_return"*)
        entrypoint_log "ignoring $var: it contains a line break" >&2
        continue
        ;;
    esac
    refusal=
    case $key in
      supabaseUrl)
        supabase_project_url "$value" ||
          refusal="it is not an http(s) URL of only a host, port and path"
        ;;
      supabaseAnonKey)
        supabase_publishable_key "$value" ||
          refusal="it is not one Supabase publishable key"
        ;;
    esac
    if [ -n "$refusal" ]; then
      entrypoint_log "ignoring $var: $refusal, and /config.js is public" >&2
      continue
    fi
    # printf, not echo: some sh implementations (dash) expand backslash escapes
    # in echo's arguments, which would undo js_string's escaping.
    printf '  %s: %s,\n' "$key" "$(js_string "$value")"
    set_keys="$set_keys $key"
  done <<EOF
multiplayerServerUrl PHASE_MULTIPLAYER_SERVER_URL
previewSiteUrl PHASE_PREVIEW_SITE_URL
supabaseUrl PHASE_SUPABASE_URL
supabaseAnonKey PHASE_SUPABASE_ANON_KEY
EOF
  echo "};"
} >"$tmp"
mv "$tmp" "$out_dir/config.js"

# A lone Supabase key is written like any other, but the client reads the pair
# or nothing, so a deployment with one would quietly keep syncing with the
# build-time project. Say so where the operator looks. Checked on the keys
# written, so a variable dropped above (a line break, or a key that is not
# public) counts as unset.
supabase_keys=0
for key in supabaseUrl supabaseAnonKey; do
  case " $set_keys " in
    *" $key "*) supabase_keys=$((supabase_keys + 1)) ;;
  esac
done
if [ "$supabase_keys" -eq 1 ]; then
  entrypoint_log "PHASE_SUPABASE_URL and PHASE_SUPABASE_ANON_KEY name one project: with only one usable, the client ignores both" >&2
fi

if [ -n "$set_keys" ]; then
  entrypoint_log "wrote $out_dir/config.js, setting:$set_keys"
else
  entrypoint_log "wrote $out_dir/config.js with no keys: no PHASE_* variable is set"
fi
