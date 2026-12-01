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
#     as a pair, a lone one is reported at start, and only a browser key
#     (publishable, or an anon JWT) is ever written to the public file.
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
supabase_key=sb_publishable_example

# Runs the start script with the given VAR=value arguments as its whole
# environment. Sets $warnings to what it said on stderr and $written to the
# window.__PHASE_CONFIG__ it wrote, both from that one run, and fails the test
# if it exits non-zero (which would stop the container from starting).
start_script() {
  local out="$work_dir/start-config"
  rm -rf "$out"
  warnings=$({ env -i PATH="$PATH" PHASE_WEB_CONFIG_DIR="$out" "$@" \
    sh "$image_dir/40-phase-web-config.sh" >/dev/null; } 2>&1) ||
    fail "the start script exits non-zero with: ${*:-nothing set}"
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
refused_warning='is not a Supabase publishable or anon key'

# <label> <expected keys, space-separated key=value> <pair warning: yes|no> <VAR=value>...
supabase_case() {
  local label=$1 expected=$2 warns=$3 want
  shift 3
  start_script "$@"
  # shellcheck disable=SC2086
  want=$(expect_written $expected)
  [ "$written" = "$want" ] || fail "$label: config.js reads as $written, expected $want"
  if [ "$warns" = yes ]; then
    grep -qF "$pair_warning" <<<"$warnings" || fail "$label: no warning that the client ignores a lone Supabase key"
  else
    ! grep -qF "$pair_warning" <<<"$warnings" || fail "$label: warns about a lone Supabase key"
  fi
}

# Positive controls first: the "no warning" and "key absent" cases below would
# pass against a script that never warns or never writes these keys.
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

# /config.js is public, so only a key meant for browsers may reach it.
# A legacy key is a JWT; its role claim tells the anon key from service_role.
jwt() {
  node -e '
    const b64url = (text) => Buffer.from(text).toString("base64url");
    console.log([b64url(JSON.stringify({ alg: "HS256", typ: "JWT" })), b64url(process.argv[1]), "c2lnbmF0dXJl"].join("."));
  ' "$1"
}
# Three payload lengths in a row cover every base64url padding case, and the
# last payload encodes to both base64url-only characters, - and _.
anon_payloads=(
  '{"iss":"supabase","ref":"a","role":"anon"}'
  '{"iss":"supabase","ref":"ab","role":"anon"}'
  '{"iss":"supabase","ref":"abc","role":"anon"}'
  '{"role":"anon","x":"???~~~>>>"}'
)
anon_jwt=$(jwt "${anon_payloads[3]}")
[[ ${anon_jwt%.*} == *-* && ${anon_jwt%.*} == *_* ]] ||
  fail "the fixture meant to carry - and _ no longer does: $anon_jwt"
for payload in "${anon_payloads[@]}"; do
  anon_jwt=$(jwt "$payload")
  supabase_case "anon JWT key $payload" "supabaseUrl=$supabase_url supabaseAnonKey=$anon_jwt" no \
    "PHASE_SUPABASE_URL=$supabase_url" "PHASE_SUPABASE_ANON_KEY=$anon_jwt"
done
service_role_jwt=$(jwt '{"iss":"supabase","ref":"abc","role":"service_role"}')
# A refused value is one key that is not for browsers, or a browser key with a
# second key (or an env file's inline comment) after it.
for secret in sb_secret_example "$service_role_jwt" not-a-supabase-key \
  "$supabase_key sb_secret_example" "${supabase_key}sb_secret_example" \
  "${supabase_key}.sb_secret_example" "${supabase_key}$service_role_jwt" \
  "$service_role_jwt$supabase_key" "$supabase_key # the browser key" \
  "$anon_jwt $service_role_jwt" "$anon_jwt.$service_role_jwt"; do
  supabase_case "refused key $secret" "supabaseUrl=$supabase_url" yes \
    "PHASE_SUPABASE_URL=$supabase_url" "PHASE_SUPABASE_ANON_KEY=$secret"
  grep -qF "$refused_warning" <<<"$warnings" || fail "refused key $secret: dropped without saying why"
  ! grep -qF "$secret" "$written_file" || fail "refused key $secret: it still appears in config.js"
  ! grep -qF "$secret" <<<"$warnings" || fail "refused key $secret: the start log repeats it"
done

echo "assert-web-image-defaults: PASS"
