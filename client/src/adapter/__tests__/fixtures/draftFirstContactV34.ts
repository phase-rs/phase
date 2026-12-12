// Raw transport bytes (base64). v34 source: c09181dd8b60f2a7ca97746478a016443a1645d7.
// The *_request and *_accepted frames retain the original v34 guest/host exchange.
// The *_current_request frames came from guest 5a154d17d49ce8c8026421b92b64cc4af2048f4f (v35).
// The *_rejected frames came from the v34 host after receiving those exact v35 bytes.
// Run from the v35 source root with client dependencies installed:
//   . ~/.phase-env
//   export TMPDIR=/mnt/data/dev/kg1-scratch/tmp
//   capture_dir=$(mktemp -d "$TMPDIR/draft-v34.XXXXXX")
//   git archive c09181dd8b | tar -x -C "$capture_dir"
//   ln -s "$PWD/client/node_modules" "$capture_dir/client/node_modules"
//   fixture=client/src/adapter/__tests__/fixtures/captureDraftV34.test.ts.txt
//   capture_test=client/src/adapter/__tests__/captureDraftV34.test.ts
//   cp "$fixture" "$capture_dir/$capture_test"
//   (cd "$capture_dir" && node scripts/protocol-versions.mjs generate)
//   current_dir=$(mktemp -d "$TMPDIR/draft-v35.XXXXXX")
//   git archive 5a154d17d49ce8c8026421b92b64cc4af2048f4f | tar -x -C "$current_dir"
//   ln -s "$PWD/client/node_modules" "$current_dir/client/node_modules"
//   cp client/src/wasm/*_bg.wasm client/src/wasm/*_wasm.js "$current_dir/client/src/wasm/"
//   cp "$fixture" "$current_dir/$capture_test"
//   (cd "$current_dir" && node scripts/protocol-versions.mjs generate)
//   (cd "$current_dir/client" && DRAFT_V34_OUTPUT="$capture_dir/current.json" pnpm exec vitest run --coverage.enabled=false src/adapter/__tests__/captureDraftV34.test.ts)
//   (cd "$capture_dir/client" && DRAFT_CURRENT_INPUT="$capture_dir/current.json" DRAFT_V34_OUTPUT="$capture_dir/v34.json" pnpm exec vitest run --coverage.enabled=false src/adapter/__tests__/captureDraftV34.test.ts)
// Take *_current_request from current.json and *_rejected from v34.json. The v34 pass
// also captures the same-version request and acknowledgement for each contact.
export const draftFirstContactV34 = {
  "join_request": "AHsidHlwZSI6ImRyYWZ0X2pvaW4iLCJkaXNwbGF5TmFtZSI6IkFsaWNlIiwiZHJhZnRQcm90b2NvbFZlcnNpb24iOjM0fQ==",
  "join_accepted": "AR+LCAAAAAAAAAPVVl1rHDsM/S96dmCm2dyk89amXG6hLQspfSnBaGzNRqw/5tqebrch/73IM5tkG9rnLsyDJY3lcySBzj2U/UjQgU04FL0jZ6InULO9TrFEE90XSpljgO58tUQ+xy0F6KBv8KI9vzRnaK/wbLVqX59dtfbq7OL15VU7mEvTkGTLhOV9sPQdulbBN6YddPeQC5YpQwcfYt/vQcGWg4UO1ok8UwIFDqdg7rTBEXt2XPbQwacYKkDOJXE/lQoM1my2b4JdY86gwETvMVhKWSf6f+JEFrpGgZlSolD0iGarw+R7StU/8i825qwtJzJL+g80FDi+D12YnFNweEDXJCZOoTzlzOTmHNpHK3V+V5OCgjFGB93X26WgmoaBTMmzS4J6k+I0ZimUiS6mR1t+kK4dOYw3R3bCxGX/8s7ArlDScRRQh7s1/e8jlVMFsrvjQpVd76bDodaikULMRd4kktloHhTsYtrmEQ09tZCpZnqOT8dkpfBSz6NLKe60cZgzD2xwbsU9mERYpkSaQy4YDGm2C94Qw2+jDw/zHIpxX0+a55Fs6jSNDvc6oJcu/Rez9Iiz7mOBbkCXSaoRApkiNEuaSMEdZp2n3nMpZLUlKcTy79z9w4B/iuWddJnDBhSgKfyN5iF8mpc6BmS1wWSfuQcpxDTqeUokOLNRxxzaFxzeODZ0WiRevSDxR/yL5y8icH7qBFanTuDi1An8c+oELk+OgCw6MfRIaVnt7UpEgLzLP2RhfW1Xqn63Bz8VbaKtMSEo3yG2AKa6eBvVqOb2kQWNz59plhsLxnMFnkNlXx+GbtUoQGuxd/QIGNYOOYjMeZ8dBgsKbnboR1DwUfIgB1Dwb0yUi2Aq7CnpRB45cNhonw/SRRak5bA5bPtF3aQ4hXmVB/ouYoeT3FvcrYISpyS9DUUPMXks0MHNjqv0GqPVY3RsRKtdRz9SYemRhOZEy2sei0i7GAbeyFqf7UWOvo0tyMKurbqepdNIFSw8Uwg3BUWPVOHwEy2XpbDLCgAA",
  "join_rejected": "AHsidHlwZSI6ImRyYWZ0X3JlY29ubmVjdF9yZWplY3RlZCIsImtpbmQiOiJQcm90b2NvbE1pc21hdGNoIiwicmVhc29uIjoiRHJhZnQgcHJvdG9jb2wgbWlzbWF0Y2g6IGhvc3QgdjM0LCBjbGllbnQgdjM1LiBSZWZyZXNoIGJvdGggd2luZG93cy4ifQ==",
  "reconnect_request": "AHsidHlwZSI6ImRyYWZ0X3JlY29ubmVjdCIsImRyYWZ0VG9rZW4iOiJvbGQtdG9rZW4iLCJkcmFmdFByb3RvY29sVmVyc2lvbiI6MzR9",
  "reconnect_accepted": "AR+LCAAAAAAAAAPVVk1v1EAM/S8+zyFLF5Byg1YIJEArVeJSVaPJjLO1djITPA7bpep/R55k2y6IAzdWymFsxx/PtuT3AHIYEVoI7HqxjD6nhF6s8zsws3bDWbLP8RtyoZygvVgbKOjkUwp4D+3KwA/CPbQPUMTJVKCFz7nrDmBgRylACxvGgZDBQHRT8nfWu9F1FEkO0MLXnFCTURGmbpKaBDbkd+9S2LhSwIDPw+BSQC6W8ftEjAHaxoCfmDGJHZ3f2TQNHXLVj/Sb7EqxgRj9Ev4z9gKn/tCmKUYDxwS2BvF5SvIcs2CcY9ghB+3cVQ0KBsacI7Q3t0vbLPY9eimzSo12y3kaizbK55j5SdYfdA4nCj/4E5kdkxz+9OkpCrLNoxZ19K3h/26pmGoh+zsSrOi6OB0ftReNNmJu8pYRE7TNo4F95l0ZncfnERLWSC/rs5mDNl77eeLEeW99dKVQT97No3gAz+hkYrSUirjk0VJY6k05/dX6+DjvoQoP9WVpXsmmbtMY3cEmN+iUPuaiM6JiuyzQ9i4W1G7UbVeYwhMauHPFlqkbSASDDaiNWP6dp39c8K9ZrnTKlLZgwHmhHzgv4fO+1DXAYL3j8ELdayOm0c5bosYZjTnFsPoDw3nV/+rf6l80/xGAi3MHsD53AK/PHcCbcwfw9uwA6I1TwY7Iy1VfrfX+a176qbfqZrU29bs96lGsz6HaFKB+R9tSMNab25jGNLdPKHB8maZZPJYaLwwMlCr6mhjadWPAheC6iE8FwyY6SspwPpXoUgAD13s3jGDgi8ZxlMDAh8xYRGsSGpAt4+AoUdraoRxZi97GQGl7PPQLseE8pfmKJ7xXnkOsfot6ZUDyxDrbJLbPPDiBFq73VFnXmIMdcySvNO0yDyMK6YzUNAdasg1OlNXl1NNWL/osL9zyfV6B3uo6qsuZNcELVnAtTjlIJQu/AHYDbpyRCgAA",
  "reconnect_rejected": "AHsidHlwZSI6ImRyYWZ0X3JlY29ubmVjdF9yZWplY3RlZCIsImtpbmQiOiJQcm90b2NvbE1pc21hdGNoIiwicmVhc29uIjoiRHJhZnQgcHJvdG9jb2wgbWlzbWF0Y2g6IGhvc3QgdjM0LCBjbGllbnQgdjM1LiBSZWZyZXNoIGJvdGggd2luZG93cy4ifQ==",
  "join_current_request": "AHsidHlwZSI6ImRyYWZ0X2pvaW4iLCJkaXNwbGF5TmFtZSI6IkFsaWNlIiwiZHJhZnRQcm90b2NvbFZlcnNpb24iOjM1fQ==",
  "reconnect_current_request": "AHsidHlwZSI6ImRyYWZ0X3JlY29ubmVjdCIsImRyYWZ0VG9rZW4iOiJvbGQtdG9rZW4iLCJkcmFmdFByb3RvY29sVmVyc2lvbiI6MzV9"
} as const;
