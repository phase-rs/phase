#!/usr/bin/env bash
set -euo pipefail

# Asserts that the phase-web image's own defaults, used when it runs without this
# chart, serve the site the way the chart's ConfigMap does:
#
#   - client/deploy/phase-web/nginx.conf is the chart's nginx.conf rendered with
#     web.server.port=8080, except for the one line that says where /config.js
#     comes from. Comments may differ; directives may not.
#   - 40-phase-web-config.sh, given the same addresses as environment variables,
#     yields a /config.js the client reads exactly as it reads the chart's: the
#     files are evaluated and their window.__PHASE_CONFIG__ objects compared,
#     because comments and layout are free to differ.
#   - The Supabase variables, which have no chart value yet, reach /config.js
#     as a pair, a lone one is reported at start, and only a plain http(s)
#     project URL and one publishable key are ever written to the public file.
#
# Needs helm and node (both on GitHub's ubuntu runners).

chart_dir=$(cd "$(dirname "$0")/.." && pwd)
repo_root=$(cd "$chart_dir/../../.." && pwd)
image_dir="$repo_root/client/deploy/phase-web"
work_dir=$(mktemp -d)
trap 'rm -rf "$work_dir"' EXIT

fail() { echo "assert-web-image-defaults: $*" >&2; exit 1; }

command -v node >/dev/null || fail "node is required to evaluate config.js"

# The port nginx-unprivileged exposes, and the one the image's nginx.conf listens on.
image_port=8080
web_digest=sha256:0000000000000000000000000000000000000000000000000000000000000000

render_web_configmap() {
  helm template phase-server "$chart_dir" \
    --show-only templates/web-configmap.yaml \
    --set ingress.host=phase.example.test \
    --set ingress.tls.clusterIssuer=letsencrypt \
    --set web.enabled=true --set web.image.digest=$web_digest \
    --set web.server.port=$image_port \
    "$@"
}

# The literal block `$1: |` of a rendered ConfigMap on stdin, dedented.
configmap_file() {
  awk -v key="$1" '
    $0 == "  " key ": |" { on = 1; next }
    on && /^  [^ ]/ { exit }
    on { sub(/^    /, ""); print }
  '
}

# Directives only: no comment lines, blank lines or trailing whitespace.
directives() {
  sed -e 's/[[:space:]]*$//' -e '/^[[:space:]]*#/d' -e '/^$/d' "$1"
}

# ── nginx.conf ───────────────────────────────────────────────────────────────
render_web_configmap | configmap_file nginx.conf >"$work_dir/chart-nginx.conf"
grep -q "listen 0.0.0.0:$image_port;" "$work_dir/chart-nginx.conf" ||
  fail "could not extract the chart's nginx.conf on port $image_port — the extractor is broken, not the config"

# The one intended difference. Counted on both sides so a second `root` for
# config.js, or a moved one, cannot pass as "the same file".
chart_root='root /etc/phase-web;'
image_root='root /tmp/phase-web;'
[ "$(grep -cF "$chart_root" "$work_dir/chart-nginx.conf")" -eq 1 ] ||
  fail "the chart's nginx.conf no longer has exactly one '$chart_root' — update this test and the image's nginx.conf together"
[ "$(grep -cF "$image_root" "$image_dir/nginx.conf")" -eq 1 ] ||
  fail "client/deploy/phase-web/nginx.conf must serve /config.js from /tmp/phase-web, where 40-phase-web-config.sh writes it"

# ── The image actually uses these files, and they agree on the path ─────────
# Everything below checks files; these lines check that the Dockerfile installs
# them where nginx and its entrypoint look, and that the script writes config.js
# where the nginx.conf serves it from. Either one moving alone would ship an
# image that answers /config.js with a 404 while every other check passed.
dockerfile="$repo_root/deploy/phase-web.Dockerfile"
for copy in \
  "COPY --chmod=0644 deploy/phase-web/nginx.conf /etc/nginx/nginx.conf" \
  "COPY --chmod=0755 deploy/phase-web/40-phase-web-config.sh /docker-entrypoint.d/"; do
  grep -qxF "$copy" "$dockerfile" ||
    fail "deploy/phase-web.Dockerfile no longer has '$copy', so the image would not use the file this test checks"
done
grep -qxF 'out_dir=${PHASE_WEB_CONFIG_DIR:-/tmp/phase-web}' "$image_dir/40-phase-web-config.sh" ||
  fail "40-phase-web-config.sh must write to /tmp/phase-web by default, where the image's nginx.conf serves /config.js from ($image_root)"

directives "$work_dir/chart-nginx.conf" | sed "s|$chart_root|$image_root|" >"$work_dir/chart.directives"
directives "$image_dir/nginx.conf" >"$work_dir/image.directives"
if ! diff -u "$work_dir/chart.directives" "$work_dir/image.directives" >"$work_dir/nginx.diff"; then
  cat "$work_dir/nginx.diff" >&2
  fail "client/deploy/phase-web/nginx.conf differs from the chart's web nginx.conf (above: - chart, + image)"
fi

# ── config.js ────────────────────────────────────────────────────────────────
# window.__PHASE_CONFIG__ after running file $1 the way a page would, as JSON
# with sorted keys; "undefined" if the file does not define it.
evaluate_config() {
  node -e '
    const vm = require("vm");
    const window = {};
    vm.runInNewContext(require("fs").readFileSync(process.argv[1], "utf8"), { window });
    const config = window.__PHASE_CONFIG__;
    console.log(config === undefined ? "undefined"
      : JSON.stringify(config, Object.keys(config).sort()));
  ' "$1"
}

# Runs the entrypoint script with the given VAR=value arguments as its whole
# environment and evaluates what it wrote.
image_config() {
  local out="$work_dir/image-config"
  rm -rf "$out"
  env -i PATH="$PATH" NGINX_ENTRYPOINT_QUIET_LOGS=1 PHASE_WEB_CONFIG_DIR="$out" "$@" \
    sh "$image_dir/40-phase-web-config.sh"
  evaluate_config "$out/config.js"
}

chart_config() {
  render_web_configmap "$@" | configmap_file config.js >"$work_dir/chart-config.js"
  evaluate_config "$work_dir/chart-config.js"
}

server_url=wss://phase.example.test/ws
preview_url=https://preview.example.test/

# Same addresses through each door: chart values on the left, environment on the right.
same_config() {
  local label=$1 chart_args=$2 env_args=$3 chart image
  # Word splitting is the point: each string is a list of arguments.
  # shellcheck disable=SC2086
  chart=$(chart_config $chart_args)
  # shellcheck disable=SC2086
  image=$(image_config $env_args)
  [ "$chart" != undefined ] || fail "$label: the chart's config.js defines no window.__PHASE_CONFIG__"
  [ "$chart" = "$image" ] ||
    fail "$label: the chart's config.js reads as $chart, the image's as $image"
}

same_config "nothing set" "" ""
same_config "server only" \
  "--set web.defaultMultiplayerServerUrl=$server_url" \
  "PHASE_MULTIPLAYER_SERVER_URL=$server_url"
same_config "preview only" \
  "--set web.previewSiteUrl=$preview_url" \
  "PHASE_PREVIEW_SITE_URL=$preview_url"
same_config "both" \
  "--set web.defaultMultiplayerServerUrl=$server_url --set web.previewSiteUrl=$preview_url" \
  "PHASE_MULTIPLAYER_SERVER_URL=$server_url PHASE_PREVIEW_SITE_URL=$preview_url"

# Positive control: the comparison above must be able to see a value at all,
# or "nothing set" and "both" would pass for the same wrong reason.
[ "$(image_config PHASE_MULTIPLAYER_SERVER_URL=$server_url)" = "{\"multiplayerServerUrl\":\"$server_url\"}" ] ||
  fail "the image's config.js does not carry PHASE_MULTIPLAYER_SERVER_URL through"

# Values the chart refuses to render still must not break the file: the client
# ignores an unparseable address, but a syntax error would drop every key.
tricky='wss://phase.example.test/ws"x\y'
expected=$(node -e 'console.log(JSON.stringify({ multiplayerServerUrl: process.argv[1] }))' "$tricky")
[ "$(image_config "PHASE_MULTIPLAYER_SERVER_URL=$tricky")" = "$expected" ] ||
  fail "a quote or backslash in PHASE_MULTIPLAYER_SERVER_URL is not escaped"
[ "$(image_config "PHASE_MULTIPLAYER_SERVER_URL=wss://a.example.test/ws
x" "PHASE_PREVIEW_SITE_URL=$preview_url")" = "{\"previewSiteUrl\":\"$preview_url\"}" ] ||
  fail "a line break in one variable must drop that key only"

# ── Supabase: image only, the chart has no value for these yet ──────────────
supabase_url=https://project-ref.example.test
# The documented shape, sb_publishable_<22 random>_<8 checksum>, with - and _
# inside both parts.
supabase_key=sb_publishable_AbCdEfGhIjKlMnOpQr-_St_Ab-_12cD
[ ${#supabase_key} -eq 46 ] || fail "the publishable key fixture is not the documented 46 characters"

# Runs the start script with the given VAR=value arguments as its whole
# environment. From that one run, sets $warnings to its stderr, $printed to its
# stdout and $written to the window.__PHASE_CONFIG__ it wrote, and fails the
# test if it exits non-zero (which would stop the container from starting).
start_script() {
  local out="$work_dir/start-config"
  rm -rf "$out" "$work_dir/start-stdout"
  warnings=$({ env -i PATH="$PATH" PHASE_WEB_CONFIG_DIR="$out" "$@" \
    sh "$image_dir/40-phase-web-config.sh" >"$work_dir/start-stdout"; } 2>&1) ||
    fail "the start script exits non-zero with: ${*:-nothing set}"
  printed=$(cat "$work_dir/start-stdout")
  written=$(evaluate_config "$out/config.js")
  written_file="$out/config.js"
}

# $written as JSON with sorted keys, for the given key=value pairs.
expect_written() {
  node -e '
    const config = Object.fromEntries(process.argv.slice(1).map((pair) => {
      const at = pair.indexOf("=");
      return [pair.slice(0, at), pair.slice(at + 1)];
    }));
    console.log(JSON.stringify(config, Object.keys(config).sort()));
  ' "$@"
}

pair_warning='name one project'

# <label> <expected keys, space-separated key=value> <pair warning: yes|no> <VAR=value>...
supabase_case() {
  local label=$1 expected=$2 warns=$3 want
  shift 3
  start_script "$@"
  # shellcheck disable=SC2086
  want=$(expect_written $expected)
  [ "$written" = "$want" ] || fail "$label: config.js reads as $written, expected $want"
  # Only the script's own messages, which name variables and never values. A
  # shell error (say, a test on an over-long number) would echo part of one.
  ! grep -v '^40-phase-web-config\.sh: ' <<<"$warnings" | grep -q . ||
    fail "$label: the start log has a line that is not the script's own: $warnings"
  if [ "$warns" = yes ]; then
    grep -qF "$pair_warning" <<<"$warnings" || fail "$label: no warning that the client ignores a lone Supabase key"
  else
    ! grep -qF "$pair_warning" <<<"$warnings" || fail "$label: warns about a lone Supabase key"
  fi
}

# Positive controls first: the "no warning" and "value absent" cases below
# would pass against a script that never warns or never writes these keys.
supabase_case "pair" "supabaseUrl=$supabase_url supabaseAnonKey=$supabase_key" no \
  "PHASE_SUPABASE_URL=$supabase_url" "PHASE_SUPABASE_ANON_KEY=$supabase_key"
supabase_case "URL only" "supabaseUrl=$supabase_url" yes "PHASE_SUPABASE_URL=$supabase_url"
supabase_case "key only" "supabaseAnonKey=$supabase_key" yes "PHASE_SUPABASE_ANON_KEY=$supabase_key"
supabase_case "nothing set" "" no
# A value dropped for its line break counts as unset; its sibling is still written.
supabase_case "URL with a line break" "supabaseAnonKey=$supabase_key" yes "PHASE_SUPABASE_URL=$supabase_url
x" "PHASE_SUPABASE_ANON_KEY=$supabase_key"
grep -qF "ignoring PHASE_SUPABASE_URL: it contains a line break" <<<"$warnings" ||
  fail "a Supabase URL with a line break is dropped without saying why"

# Self-hosted projects sit at any http(s) host, port and path.
for url in http://localhost:8000 https://supabase.example.test/ \
  https://supabase.example.test:8443/api/v1 https://abcdefghijklmnopqrst.supabase.co \
  https://supabase.example.test:65535 https://supabase.example.test:0 \
  https://supabase.example.test:0008000; do
  supabase_case "project URL $url" "supabaseUrl=$url supabaseAnonKey=$supabase_key" no \
    "PHASE_SUPABASE_URL=$url" "PHASE_SUPABASE_ANON_KEY=$supabase_key"
done

# /config.js is public. A refused value must be absent from it and from both
# output streams, and the start log must say which variable was left out.
# <variable> <value> <the other variable's VAR=value> <what the other writes>
refused_case() {
  local var=$1 value=$2 other=$3 other_written=$4
  supabase_case "$var refuses '$value'" "$other_written" yes "$var=$value" "$other"
  grep -qF "ignoring $var: it is not" <<<"$warnings" || fail "$var '$value' is dropped without saying why"
  ! grep -qF -- "$value" "$written_file" || fail "$var '$value' still appears in config.js"
  ! grep -qF -- "$value" <<<"$warnings$printed" || fail "$var '$value' appears in the start output"
}

# A legacy key is a JWT. None is accepted, whatever its claims: a session
# token can carry "anon" in nested metadata, and the payload may not be JSON.
jwt() {
  node -e '
    const b64url = (text) => Buffer.from(text).toString("base64url");
    console.log([b64url(JSON.stringify({ alg: "HS256", typ: "JWT" })), b64url(process.argv[1]), "c2lnbmF0dXJl"].join("."));
  ' "$1"
}
anon_jwt=$(jwt '{"iss":"supabase","ref":"abc","role":"anon"}')
service_role_jwt=$(jwt '{"iss":"supabase","ref":"abc","role":"service_role"}')
nested_anon_jwt=$(jwt '{"role":"authenticated","user_metadata":{"role":"anon"}}')
text_jwt=$(jwt 'role anon')
# A secret key of the same shape, built from the publishable fixture's random
# part and checksum so that no key-shaped literal sits in the source (GitHub
# push protection rejects one, even a fake).
secret_key=sb_secret_${supabase_key#sb_publishable_}
for value in "$secret_key" "$anon_jwt" "$service_role_jwt" "$nested_anon_jwt" "$text_jwt" \
  sb_publishable_ "${supabase_key%?}" "${supabase_key}x" "${supabase_key/_Ab-_/xAb-_}" \
  "${supabase_key/AbCd/Ab.d}" "$supabase_key $secret_key" "$supabase_key$secret_key" \
  "$supabase_key # the browser key" not-a-supabase-key; do
  refused_case PHASE_SUPABASE_ANON_KEY "$value" "PHASE_SUPABASE_URL=$supabase_url" "supabaseUrl=$supabase_url"
done

# A URL with credentials, a query or a fragment, or a key in the URL variable.
for value in "$secret_key" "$service_role_jwt" \
  https://user:password@supabase.example.test https://supabase.example.test@evil.example.test \
  "https://supabase.example.test/?apikey=$secret_key" https://supabase.example.test/#token \
  "$supabase_url/$secret_key" "$supabase_url/api$secret_key" "$supabase_url/$supabase_key" \
  "$supabase_url/$service_role_jwt" "$supabase_url.$service_role_jwt" \
  https://user:password:8000 https://supabase.example.test:80:80 \
  "https://supabase.example.test/$secret_key%" ftp://supabase.example.test https:// \
  https://:8000 https://supabase.example.test: https://supabase.example.test:80a \
  https://supabase.example.test:65536 https://supabase.example.test:99999/api \
  https://supabase.example.test:0000065536 https://supabase.example.test:123456789012345678901 \
  "https://supabase example.test" https://-supabase.example.test "javascript:alert(1)"; do
  refused_case PHASE_SUPABASE_URL "$value" "PHASE_SUPABASE_ANON_KEY=$supabase_key" "supabaseAnonKey=$supabase_key"
done
# The two values swapped: each variable refuses the other's value, so nothing
# is written and no lone key is left to warn about.
supabase_case "swapped URL and key" "" no \
  "PHASE_SUPABASE_URL=$supabase_key" "PHASE_SUPABASE_ANON_KEY=$supabase_url"
[ "$(grep -c "ignoring PHASE_SUPABASE_.*: it is not" <<<"$warnings")" -eq 2 ] ||
  fail "swapped URL and key: both variables must be reported as left out"

echo "assert-web-image-defaults: PASS"
