import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readdirSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { flatten, requireSame, split } from "./browser-shards.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const weights = { defaultSeconds: 5, specs: { "slow.spec.ts": 60 } };
const suite = (file, count) => Array.from({ length: count }, (_, i) => ({ file, entry: `[chromium] › ${file} › test ${i}` }));

test("flatten builds one test-list line per test and project", () => {
  const spec = (title, ...projects) => ({ title, file: "a.spec.ts", tests: projects.map((projectName) => ({ projectName })) });
  const report = {
    errors: [],
    suites: [{
      title: "a.spec.ts",
      specs: [spec("top", "chromium", "other")],
      suites: [{ title: "outer", specs: [], suites: [{ title: "inner", specs: [spec("top", "chromium")] }] }],
    }],
  };
  assert.deepEqual(flatten(report).map((entry) => entry.entry), [
    "[chromium] › a.spec.ts › top",
    "[other] › a.spec.ts › top",
    "[chromium] › a.spec.ts › outer › inner › top",
  ]);
  assert.throws(() => flatten({ errors: [{ message: "cannot load" }], suites: [] }), /cannot load/);
});

test("every test lands in exactly one shard, whatever the weights know", () => {
  const tests = [...suite("slow.spec.ts", 7), ...suite("unknown.spec.ts", 101), ...suite("constructor", 3)];
  for (const count of [1, 2, 8, 200]) {
    const shards = split(tests, count, weights);
    assert.equal(shards.length, count);
    requireSame(tests, shards.flatMap((shard) => shard.tests), "split");
  }
});

test("the split balances time and does not depend on the listing's order", () => {
  const tests = [...suite("slow.spec.ts", 16), ...suite("fast.spec.ts", 240)];
  const shards = split(tests, 8, weights);
  for (const shard of shards) assert.equal(shard.seconds, (16 * 60 + 240 * 5) / 8);
  assert.deepEqual(split([...tests].reverse(), 8, weights), shards);
});

test("requireSame rejects a missing, an unexpected and a repeated test", () => {
  const tests = suite("a.spec.ts", 3);
  requireSame(tests, [...tests].reverse(), "same");
  assert.throws(() => requireSame(tests, tests.slice(1), "x"), /missing: .*test 0/);
  assert.throws(() => requireSame(tests.slice(1), tests, "x"), /unexpected: .*test 0/);
  assert.throws(() => requireSame(tests, [...tests, tests[0]], "x"), /listed twice/);
  assert.throws(() => requireSame([...tests, tests[0]], tests, "x"), /listed twice/);
});

test("the committed weights are positive and name real specs", () => {
  const { defaultSeconds, specs } = JSON.parse(readFileSync(join(root, "client/e2e/shardSeconds.json"), "utf8"));
  assert.ok([defaultSeconds, ...Object.values(specs)].every((seconds) => seconds > 0));
  const files = new Set(readdirSync(join(root, "client/e2e")));
  assert.ok(Object.keys(specs).some((spec) => files.has(spec)));
});

test("a malformed shard is refused", () => {
  for (const args of [[], ["0/8", "x"], ["9/8", "x"], ["1", "x"], ["1/8"], ["1/8;x", "x"]]) {
    const result = spawnSync("node", [join(root, "scripts/browser-shards.mjs"), ...args], { encoding: "utf8" });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /usage:/);
  }
});
