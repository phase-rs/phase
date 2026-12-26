#!/usr/bin/env node
// Write one shard of the browser suite as a Playwright --test-list file:
//
//   node scripts/browser-shards.mjs 3/8 shard.txt
//
// Every shard computes the same split of the tests Playwright lists, so they
// share out the suite without talking to each other. client/e2e/shardSeconds.json
// holds the mean seconds of a test in each spec. A stale or missing number costs
// balance only, never a test.

import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const client = resolve(dirname(fileURLToPath(import.meta.url)), "../client");

// Playwright's JSON report as { file, entry }, where `entry` is the test's line
// in a --test-list file: [project] › file › describe › title.
export function flatten(report) {
  if (report.errors.length > 0) throw new Error(report.errors.map((error) => error.message).join("\n"));
  const walk = (suite, titles) => [
    ...(suite.specs ?? []).flatMap((spec) => spec.tests.map((test) => ({
      file: spec.file,
      entry: [`[${test.projectName}]`, spec.file, ...titles, spec.title].join(" › "),
    }))),
    ...(suite.suites ?? []).flatMap((child) => walk(child, [...titles, child.title])),
  ];
  return report.suites.flatMap((file) => walk(file, []));
}

const byEntry = (a, b) => (a.entry < b.entry ? -1 : a.entry > b.entry ? 1 : 0);

// Longest first, each into the shard with the least time so far.
export function split(tests, count, { defaultSeconds, specs }) {
  const seconds = (test) => (Object.hasOwn(specs, test.file) ? specs[test.file] : defaultSeconds);
  const shards = Array.from({ length: count }, () => ({ seconds: 0, tests: [] }));
  for (const test of [...tests].sort((a, b) => seconds(b) - seconds(a) || byEntry(a, b))) {
    const lightest = shards.reduce((least, shard) => (shard.seconds < least.seconds ? shard : least));
    lightest.tests.push(test);
    lightest.seconds += seconds(test);
  }
  return shards;
}

// Throw unless both lists hold the same tests, each once.
export function requireSame(expected, actual, what) {
  const wanted = new Set(expected.map((test) => test.entry));
  const got = new Set(actual.map((test) => test.entry));
  const problems = [
    ...[...wanted].filter((entry) => !got.has(entry)).map((entry) => `missing: ${entry}`),
    ...[...got].filter((entry) => !wanted.has(entry)).map((entry) => `unexpected: ${entry}`),
  ];
  if (wanted.size !== expected.length || got.size !== actual.length) problems.push("a test is listed twice");
  if (problems.length > 0) throw new Error(`${what}:\n${problems.join("\n")}`);
}

function list(...args) {
  const output = execFileSync("pnpm", ["exec", "playwright", "test", "--list", "--reporter=json", ...args], {
    cwd: client, encoding: "utf8", maxBuffer: 1 << 28, stdio: ["ignore", "pipe", "inherit"],
  });
  return flatten(JSON.parse(output));
}

function main([shard, file]) {
  const [, index, count] = /^([1-9]\d*)\/([1-9]\d*)$/.exec(shard ?? "")?.map(Number) ?? [];
  if (!file || !(index <= count)) throw new Error("usage: browser-shards.mjs <shard>/<count> <file>");

  const tests = list();
  const shards = split(tests, count, JSON.parse(readFileSync(join(client, "e2e/shardSeconds.json"), "utf8")));
  requireSame(tests, shards.flatMap((part) => part.tests), "The shards do not cover the suite exactly once");

  const mine = shards[index - 1];
  writeFileSync(file, mine.tests.map((test) => `${test.entry}\n`).join(""));
  // A test-list line is split on "›" and also selects every test nested under
  // it, so ask Playwright what this file selects instead of assuming.
  requireSame(mine.tests, list("--test-list", resolve(file)), "Playwright reads the shard's test list differently (a test title cannot contain \"›\")");
  console.log(`Shard ${shard}: ${mine.tests.length} of ${tests.length} tests, about ${Math.round(mine.seconds / 60)} minutes`);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main(process.argv.slice(2));
