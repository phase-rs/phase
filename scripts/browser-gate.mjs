#!/usr/bin/env node
// ci.yml's browser-test decisions. `plan` picks how much of client/e2e a run
// owes its commit; `gate` checks that the owed jobs passed.

import { execFileSync } from "node:child_process";
import { appendFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

// The jobs each tier must see succeed. A job missing from `needs` fails.
const TIER_JOBS = {
  none: [],
  smoke: ["browser-wasm", "draft-match-wasm-proof", "browser-smoke"],
  full: ["browser-wasm", "draft-match-wasm-proof", "browser-tests"],
};
const RANK = ["none", "smoke", "full"];

// First match wins. A path no rule names gets the full suite.
const PATH_RULES = [
  // What the browser jobs run, and what the client build and the specs read.
  ["full", /^client\//],
  ["full", /^\.github\/workflows\/ci\.yml$/],
  ["full", /^\.github\/actions\/(build-browser-wasm|run-browser-tests)\//],
  ["full", /^scripts\/(browser-(gate|shards)|protocol-versions|check-protocol-version)\.mjs$/],
  ["full", /^(data-files\.json$|fixtures\/)/],
  // The engine build.
  ["smoke", /^(crates|protocol|data|\.cargo)\//],
  ["smoke", /^(Cargo\.(toml|lock)|rust-toolchain(\.toml)?|scripts\/build-wasm\.sh)$/],
  // Neither.
  ["none", /^(scripts|docs|lobby-worker|deploy|docker|packaging|supabase|triage|probe-pin)\//],
  ["none", /^\.(github|agents|claude|codex|config|githooks|impeccable|oss-scanner)\//],
  ["none", /^(Dockerfile|\.dockerignore|\.gitignore|\.gitconfig|Caddyfile|Tiltfile|NOTICE|LICENSE-[A-Z]+|[A-Z]+\.md|\.coderabbit\.yaml|\.env\.example)$/],
];

const MERGE_QUEUE = "github-merge-queue[bot]";

export function tierForPath(path) {
  return PATH_RULES.find(([, pattern]) => pattern.test(path))?.[0] ?? "full";
}

export function tierForPaths(paths) {
  if (paths.length === 0) return "full";
  return RANK[Math.max(...paths.map((path) => RANK.indexOf(tierForPath(path))))];
}

function changedPaths(base, head) {
  for (const sha of [base, head]) {
    if (!/^[0-9a-f]{40}$/.test(sha ?? "")) throw new Error(`not a commit: ${sha}`);
  }
  const git = (...args) => execFileSync("git", args, { encoding: "utf8", maxBuffer: 1 << 28 });
  git("fetch", "--no-tags", "--depth=1", "origin", base, head);
  // --no-renames lists a moved file under its old path too.
  return git("diff", "--name-only", "--no-renames", "-z", base, head).split("\0").filter(Boolean);
}

// Whether a push outside the merge queue is still unproven: there is one since
// the last main run that succeeded. Its own run may have failed, or been
// replaced by a newer push before it started. `runs` is newest first.
export function directPushUnproven(runs, runNumber) {
  for (const run of runs) {
    if (run.run_number >= runNumber) continue;
    if (run.conclusion === "success") return false;
    if (run.actor?.login !== MERGE_QUEUE) return true;
  }
  return true;
}

async function mainRuns(env) {
  const url = `${env.GITHUB_API_URL}/repos/${env.GITHUB_REPOSITORY}/actions/workflows/ci.yml/runs?branch=main&event=push&per_page=100`;
  const response = await fetch(url, { headers: { authorization: `Bearer ${env.GH_TOKEN}` } });
  if (!response.ok) throw new Error(`${url}: HTTP ${response.status}`);
  return (await response.json()).workflow_runs;
}

export async function plan(env, { diff = changedPaths, listRuns = mainRuns } = {}) {
  try {
    switch (env.GITHUB_EVENT_NAME) {
      case "pull_request":
        return "none";
      case "merge_group":
        return tierForPaths(diff(env.MERGE_BASE, env.MERGE_HEAD));
      case "push":
        // The queue pushes the commit its merge group already tested.
        if (env.GITHUB_ACTOR !== MERGE_QUEUE) return "full";
        return directPushUnproven(await listRuns(env), Number(env.GITHUB_RUN_NUMBER)) ? "full" : "none";
      default:
        return "full";
    }
  } catch (error) {
    console.log(`::warning::Running the full browser suite, because the plan failed: ${error.message}`);
    return "full";
  }
}

// The reasons the gate must fail; empty means it passes.
export function gateProblems(needs) {
  const planned = needs["browser-plan"];
  if (planned?.result !== "success") return [`browser-plan: ${planned?.result || "no result"}`];
  const tier = planned.outputs?.tier;
  if (!Object.hasOwn(TIER_JOBS, tier ?? "")) return [`unknown tier: "${tier ?? ""}"`];
  return TIER_JOBS[tier]
    .filter((job) => needs[job]?.result !== "success")
    .map((job) => `${job}: ${needs[job]?.result || "no result"}`);
}

async function main([command]) {
  if (command === "plan") {
    const tier = await plan(process.env);
    console.log(`Browser test tier: ${tier}`);
    appendFileSync(process.env.GITHUB_OUTPUT, `tier=${tier}\n`);
  } else if (command === "gate") {
    const problems = gateProblems(JSON.parse(process.env.NEEDS));
    for (const problem of problems) console.log(`::error::Browser tests did not pass (${problem})`);
    if (problems.length > 0) process.exitCode = 1;
  } else {
    throw new Error("usage: browser-gate.mjs plan|gate");
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) await main(process.argv.slice(2));
