# Decision: asynchronous (FIFO) drafting series accepted

Issue: https://github.com/phase-rs/phase/issues/10093

The inactive-first, stacked-PR series for asynchronous (FIFO) drafting is
accepted. PR 1 may link to this issue. FIFO remains switched off in each PR
until the PR that activates it.

PR 1 scope decisions:
1. WASM build contract (`build-wasm.sh` preflight and Node tests) is dropped
   from PR 1 and becomes its own independent PR.
2. Playwright smoke test (`@playwright/test` + Quick Draft spec) is dropped from
   PR 1; it may be wired into CI in a separate PR.
3. Test-fixture extensions to the DraftPage pick test and offline local-play test
   are dropped from PR 1 unless the FIFO core needs them.

No concerns about the shape or ordering of the series; keep the 9 PRs as
proposed.
