#!/usr/bin/env bash
# Shared SHA-256 command selection.
#
# No single executable is on PATH everywhere these scripts run: a macOS PATH can
# have `shasum` without `sha256sum`, while a non-login Git Bash on Windows has
# `sha256sum` but not `shasum` (it lives in /usr/bin/core_perl, which only login
# shells add). Both print the digest as the first field.
#
# Exercised by scripts/lib/sha256_tests.sh.

# An array rather than a function so `find -exec` can run it too.
if command -v sha256sum >/dev/null 2>&1; then
  SHA256_CMD=(sha256sum)
elif command -v shasum >/dev/null 2>&1; then
  SHA256_CMD=(shasum -a 256)
else
  echo "ERROR: neither sha256sum nor shasum is on PATH." >&2
  # shellcheck disable=SC2317
  return 1 2>/dev/null || exit 1
fi
