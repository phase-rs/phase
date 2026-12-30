import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { directPushUnproven, gateProblems, plan, tierForPath, tierForPaths } from "./browser-gate.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const script = join(root, "scripts/browser-gate.mjs");
const read = (path) => readFileSync(join(root, path), "utf8");
const workflow = read(".github/workflows/ci.yml");
const QUEUE = "github-merge-queue[bot]";
const run = (run_number, login, conclusion) => ({ run_number, actor: { login }, conclusion });

test("each class of path gets its tier, and an unknown path gets the full suite", () => {
  const expected = {
    full: ["client/src/App.tsx", "client/e2e/stackReview.spec.ts", "client/package.json", "client/README.md",
      ".github/workflows/ci.yml", ".github/actions/run-browser-tests/action.yml",
      ".github/actions/build-browser-wasm/action.yml", "scripts/browser-gate.mjs", "scripts/browser-shards.mjs",
      "scripts/protocol-versions.mjs", "data-files.json", "fixtures/adapter-contract/state_update.json",
      "brand-new-directory/file", "new-root-file.json", "clientele/x", ".gitattributes"],
    smoke: ["crates/engine/src/lib.rs", "Cargo.toml", "Cargo.lock", ".cargo/config.toml", "rust-toolchain.toml",
      "rust-toolchain", "scripts/build-wasm.sh", "protocol/baseline.json", "data/bracket_lists.json"],
    none: ["docs/AI-CONTRIBUTOR.md", "README.md", "scripts/pr_review.py", "scripts/browser-gate.test.mjs",
      "lobby-worker/src/index.ts", ".github/workflows/deploy.yml", ".github/workflows/browser-tests.yml",
      ".github/actions/binaryen/action.yml", ".claude/skills/x/SKILL.md", "Dockerfile", "deploy/x"],
  };
  for (const [tier, paths] of Object.entries(expected)) {
    for (const path of paths) assert.equal(tierForPath(path), tier, path);
  }
});

test("the highest tier among the changed paths wins, and an empty diff gets the full suite", () => {
  assert.equal(tierForPaths(["docs/a.md"]), "none");
  assert.equal(tierForPaths(["docs/a.md", "crates/a.rs"]), "smoke");
  assert.equal(tierForPaths(["client/a.ts", "crates/a.rs", "docs/a.md"]), "full");
  assert.equal(tierForPaths([]), "full");
});

test("every script and action the browser jobs name runs browser tests when it changes", () => {
  const jobs = workflow.slice(workflow.indexOf("  browser-plan:\n"));
  const actions = [...new Set([...jobs.matchAll(/uses: \.\/(\.github\/actions\/[\w-]+)/g)].map((match) => match[1]))];
  assert.equal(actions.length, 2);
  const sources = [jobs, read("client/package.json"), ...actions.map((action) => read(`${action}/action.yml`))].join("\n");
  const scripts = [...new Set([...sources.matchAll(/scripts\/[\w.-]+\.(?:mjs|sh|py|ts)/g)].map((match) => match[0]))];
  assert.ok(scripts.includes("scripts/build-wasm.sh") && scripts.includes("scripts/browser-shards.mjs"));
  for (const path of [...scripts, ...actions.map((action) => `${action}/action.yml`)]) {
    assert.ok(existsSync(join(root, path)), path);
    assert.notEqual(tierForPath(path), "none", path);
  }
});

test("a push to main that touches a browser input starts a CI run", () => {
  const filter = workflow.slice(workflow.indexOf("    paths:\n"), workflow.indexOf("  pull_request:\n"));
  const globs = [...filter.matchAll(/^      - '(.+)'$/gm)].map((match) => match[1]);
  assert.ok(globs.includes("client/**"));
  // GitHub's globs, unlike path.matchesGlob, match dotfiles too.
  const matches = (path, glob) => new RegExp(`^${glob.replaceAll(".", "\\.").replace(/\*\*|\*/g, (star) => (star === "**" ? ".*" : "[^/]*"))}$`).test(path);
  const files = execFileSync("git", ["ls-files", "-z"], { cwd: root, encoding: "utf8", maxBuffer: 1 << 28 });
  const inputs = files.split("\0").filter((path) => path && tierForPath(path) !== "none");
  assert.deepEqual(inputs.filter((path) => !globs.some((glob) => matches(path, glob))), []);
});

test("each event plans its tier", async () => {
  const tier = (env, paths, runs) => plan(env, {
    diff: () => { if (!paths) throw new Error("no diff"); return paths; },
    listRuns: async () => { if (!runs) throw new Error("no runs"); return runs; },
  });
  const push = { GITHUB_EVENT_NAME: "push", GITHUB_ACTOR: QUEUE, GITHUB_RUN_NUMBER: "9" };
  assert.equal(await tier({ GITHUB_EVENT_NAME: "pull_request" }), "none");
  assert.equal(await tier({ GITHUB_EVENT_NAME: "merge_group" }, ["client/a.ts"]), "full");
  assert.equal(await tier({ GITHUB_EVENT_NAME: "merge_group" }, ["crates/a.rs"]), "smoke");
  assert.equal(await tier({ GITHUB_EVENT_NAME: "merge_group" }, ["docs/a.md"]), "none");
  assert.equal(await tier({ GITHUB_EVENT_NAME: "merge_group" }), "full");
  assert.equal(await tier(push, null, [run(8, QUEUE, "success")]), "none");
  assert.equal(await tier(push, null, [run(8, "a-person", "failure")]), "full");
  assert.equal(await tier(push), "full");
  assert.equal(await tier({ ...push, GITHUB_ACTOR: "a-person" }, null, [run(8, QUEUE, "success")]), "full");
  assert.equal(await tier({ GITHUB_EVENT_NAME: "workflow_dispatch" }), "full");
  assert.equal(await tier({}), "full");
});

test("a direct push stays unproven until a later main run succeeds", () => {
  assert.equal(directPushUnproven([run(9, QUEUE, null), run(8, QUEUE, "success"), run(7, "a-person", "failure")], 9), false);
  assert.equal(directPushUnproven([run(8, QUEUE, "failure"), run(7, "a-person", "cancelled"), run(6, QUEUE, "success")], 9), true);
  assert.equal(directPushUnproven([run(8, QUEUE, "failure"), run(7, QUEUE, "cancelled"), run(6, QUEUE, "success")], 9), false);
  // A person's green run ran the full suite.
  assert.equal(directPushUnproven([run(8, "a-person", "success")], 9), false);
  // A newer run says nothing about this commit, and neither does a history with no success.
  assert.equal(directPushUnproven([run(10, QUEUE, "success"), run(8, "a-person", "failure")], 9), true);
  assert.equal(directPushUnproven([run(8, QUEUE, "failure")], 9), true);
});

test("the plan command diffs the merge group's own commits, moves included", (t) => {
  const path = mkdtempSync(join(tmpdir(), "browser-gate-"));
  t.after(() => rmSync(path, { recursive: true, force: true }));
  const git = (cwd, ...args) => execFileSync("git", args, { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim();
  const origin = join(path, "origin");
  git(path, "init", "-q", "-b", "main", origin);
  git(origin, "config", "user.name", "test");
  git(origin, "config", "user.email", "test@example.com");
  git(origin, "config", "uploadpack.allowAnySHA1InWant", "true");
  const commit = (...args) => {
    git(origin, ...args);
    git(origin, "commit", "-q", "-m", "change");
    return git(origin, "rev-parse", "HEAD");
  };
  const add = (file) => {
    execFileSync("mkdir", ["-p", dirname(join(origin, file))]);
    writeFileSync(join(origin, file), `${file}\n`);
    return commit("add", "-A");
  };
  const first = add("client/a.ts");
  const engine = add("crates/a.rs");
  const docs = add("docs/a b.md");
  const moved = commit("mv", "client/a.ts", "docs/a.ts");
  // As in CI: a depth-1 checkout of the head only.
  const clone = join(path, "clone");
  git(path, "clone", "-q", "--depth=1", `file://${origin}`, clone);
  const output = join(path, "output");
  const planned = (base, head) => {
    writeFileSync(output, "");
    const result = spawnSync("node", [script, "plan"], {
      cwd: clone, encoding: "utf8",
      env: { PATH: process.env.PATH, HOME: path, GITHUB_EVENT_NAME: "merge_group", GITHUB_OUTPUT: output, MERGE_BASE: base, MERGE_HEAD: head },
    });
    assert.equal(result.status, 0, result.stderr);
    return readFileSync(output, "utf8");
  };
  assert.equal(planned(first, engine), "tier=smoke\n");
  assert.equal(planned(engine, docs), "tier=none\n");
  assert.equal(planned(docs, moved), "tier=full\n");
  for (const bad of ["", "--output=x", "f".repeat(40)]) assert.equal(planned(bad, moved), "tier=full\n");
});

const JOBS = {
  none: [],
  smoke: ["browser-wasm", "draft-match-wasm-proof", "browser-smoke"],
  full: ["browser-wasm", "draft-match-wasm-proof", "browser-tests"],
};

function needsFor(tier) {
  const needs = { "browser-plan": { result: "success", outputs: { tier } } };
  for (const job of ["browser-wasm", "draft-match-wasm-proof", "browser-tests", "browser-smoke"]) {
    needs[job] = { result: JOBS[tier]?.includes(job) ? "success" : "skipped", outputs: {} };
  }
  return needs;
}

test("the gate passes only when every job its tier selects succeeded", () => {
  for (const [tier, jobs] of Object.entries(JOBS)) {
    assert.deepEqual(gateProblems(needsFor(tier)), [], tier);
    for (const job of jobs) {
      for (const result of ["failure", "cancelled", "skipped", "", undefined]) {
        const needs = needsFor(tier);
        needs[job].result = result;
        assert.equal(gateProblems(needs).length, 1, `${tier} ${job} ${result}`);
      }
      const needs = needsFor(tier);
      delete needs[job];
      assert.equal(gateProblems(needs).length, 1, `${tier} without ${job}`);
    }
  }
});

test("the gate fails without a successful plan and a known tier", () => {
  for (const result of ["failure", "cancelled", "skipped", ""]) {
    const needs = needsFor("none");
    needs["browser-plan"].result = result;
    assert.equal(gateProblems(needs).length, 1, result);
  }
  for (const tier of ["", undefined, "FULL", "toString", "partial"]) {
    assert.equal(gateProblems({ ...needsFor("full"), "browser-plan": { result: "success", outputs: { tier } } }).length, 1, tier);
  }
  assert.equal(gateProblems({}).length, 1);
});

test("the gate command exits with the verdict", () => {
  const status = (needs) => spawnSync("node", [script, "gate"], { env: { PATH: process.env.PATH, NEEDS: needs } }).status;
  assert.equal(status(JSON.stringify(needsFor("full"))), 0);
  assert.equal(status(JSON.stringify({ ...needsFor("full"), "browser-tests": { result: "failure" } })), 1);
  assert.notEqual(status(""), 0);
  assert.notEqual(spawnSync("node", [script]).status, 0);
});

const jobText = (name) => {
  const text = workflow.split(`\n  ${name}:\n`)[1].split(/\n  [a-z][a-z0-9-]*:\n/)[0];
  assert.ok(text);
  return text;
};

test("ci.yml runs the jobs each tier selects and gates on all of them", () => {
  for (const job of Object.keys(needsFor("none"))) assert.ok(rustCheckNeeds.includes(job), job);
  assert.match(jobText("browser-wasm"), /\n {4}if: needs\.browser-plan\.outputs\.tier != 'none'\n/);
  assert.match(jobText("browser-tests"), /\n {4}if: needs\.browser-plan\.outputs\.tier == 'full'\n/);
  assert.match(jobText("browser-smoke"), /\n {4}if: needs\.browser-plan\.outputs\.tier == 'smoke'\n/);
  for (const job of Object.keys(needsFor("none"))) assert.doesNotMatch(jobText(job), /continue-on-error/);
});

const rustCheck = jobText("rust-check");
const rustCheckNeeds = [...rustCheck.matchAll(/^ {6}- ([a-z][a-z0-9-]*)$/gm)].map((match) => match[1]);

// The exit status of rust-check's last step for these needed jobs.
function rustStepStatus(needs) {
  const shell = rustCheck.split("        run: |\n")[1].replace(/^ {10}/gm, "");
  const results = [...rustCheck.matchAll(/^ {10}(\w+_RESULT): \$\{\{ needs\.([a-z0-9-]+)\.result \}\}$/gm)];
  assert.equal(results.length, 8);
  return spawnSync("bash", ["-e", "-c", shell], {
    env: { PATH: process.env.PATH, ...Object.fromEntries(results.map(([, name, job]) => [name, needs[job]?.result ?? ""])) },
  }).status;
}

// Whether GitHub would start rust-check. If not, it is skipped, which passes.
function rustCheckStarts(needs) {
  const condition = rustCheck.match(/\n {4}if: >-\n {6}\$\{\{ (always\(\) && !\([\s\S]*?\n {6}\)) \}\}\n/)[1];
  const js = condition
    .replaceAll("always()", "true")
    .replace(/needs\.([a-z][a-z0-9-]*)\.(result|outputs\.tier)/g, (_, job, field) => `value("${job}", "${field}")`)
    .replaceAll("==", "===");
  assert.match(js.replace(/value\("[a-z0-9-]+", "[a-z.]+"\)|'[a-z]+'|true/g, ""), /^[\s()!&|=]+$/);
  const value = (job, field) => (field === "result" ? needs[job]?.result : needs[job]?.outputs?.tier) ?? "";
  return new Function("value", `return ${js};`)(value);
}

function greenNeeds(tier) {
  const needs = needsFor(tier);
  for (const job of rustCheckNeeds) needs[job] ??= { result: "success", outputs: {} };
  needs["draft-pools"].result = "skipped";
  needs["tauri-check"].result = "skipped";
  return needs;
}

test("the required rust-check job fails unless the browser gate and the Rust jobs pass", () => {
  assert.match(rustCheck, /name: Rust \(fmt, clippy, test, coverage-gate\)\n/);
  assert.match(rustCheck, /\n {10}NEEDS: \$\{\{ toJSON\(needs\) \}\}\n {8}run: node scripts\/browser-gate\.mjs gate\n/);
  assert.doesNotMatch(rustCheck, /continue-on-error|\n {6,8}(- )?if:/);
  assert.equal(rustStepStatus(greenNeeds("full")), 0);
  assert.equal(rustStepStatus({ ...greenNeeds("full"), "rust-lint": { result: "failure" } }), 1);
});

test("a green run skips rust-check, and any other result starts it", () => {
  for (const tier of Object.keys(JOBS)) {
    assert.equal(rustCheckStarts(greenNeeds(tier)), false, tier);
    const owed = rustCheckNeeds.filter((job) => !(job in needsFor(tier)) || job === "browser-plan" || JOBS[tier].includes(job));
    for (const job of owed) {
      const optional = ["draft-pools", "tauri-check"].includes(job);
      for (const result of ["failure", "cancelled", "", "new-result", ...(optional ? [] : ["skipped"])]) {
        const needs = greenNeeds(tier);
        needs[job].result = result;
        assert.equal(rustCheckStarts(needs), true, `${tier} ${job} ${result}`);
      }
      const needs = greenNeeds(tier);
      delete needs[job];
      assert.equal(rustCheckStarts(needs), true, `${tier} without ${job}`);
    }
  }
  for (const tier of ["", undefined, "partial"]) {
    const needs = greenNeeds("full");
    needs["browser-plan"].outputs.tier = tier;
    assert.equal(rustCheckStarts(needs), true, `tier ${tier}`);
  }
  assert.equal(rustCheckStarts({}), true);
});

test("rust-check is never skipped when its steps would fail", () => {
  const results = ["success", "failure", "cancelled", "skipped", undefined];
  // The step reads no browser job, so run it once for each set of Rust results.
  const rustJobs = rustCheckNeeds.filter((job) => !(job in needsFor("none")));
  const passed = new Map();
  for (const tier of [...Object.keys(JOBS), "partial"]) {
    for (const [index, first] of rustCheckNeeds.entries()) {
      for (const second of rustCheckNeeds.slice(index + 1)) {
        for (const a of results) {
          for (const b of results) {
            const needs = greenNeeds(tier);
            needs[first].result = a;
            needs[second].result = b;
            if (rustCheckStarts(needs)) continue;
            const label = `${tier} ${first}=${a} ${second}=${b}`;
            assert.deepEqual(gateProblems(needs), [], label);
            const key = JSON.stringify(rustJobs.map((job) => needs[job].result));
            if (!passed.has(key)) passed.set(key, rustStepStatus(needs));
            assert.equal(passed.get(key), 0, label);
          }
        }
      }
    }
  }
  assert.ok(passed.size > 0);
});
