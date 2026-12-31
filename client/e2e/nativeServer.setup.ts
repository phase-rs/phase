import { spawn } from "node:child_process";
import { open, readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";

import { test as setup } from "@playwright/test";

import { PHASE_SERVER_TARGET_DIR } from "../playwright.native.config";

/**
 * The native configuration's setup: builds the debug phase-server the native
 * draft spec starts. It needs a Rust toolchain; `--target-dir` keeps the
 * binary at the path the spec reads, whatever target directory the shell
 * names.
 */

const REPO_ROOT = fileURLToPath(new URL("../..", import.meta.url));
const LOG_TAIL_LINES = 40;

setup("builds the debug phase-server the native draft spec starts (needs cargo)", async () => {
  const log = setup.info().outputPath("phase-server-build.log");
  const logFile = await open(log, "w");
  let exit: number | null;
  try {
    exit = await new Promise<number | null>((resolve, reject) => {
      const child = spawn(
        "cargo",
        ["build", "-p", "phase-server", "--bin", "phase-server", "--target-dir", PHASE_SERVER_TARGET_DIR],
        { cwd: REPO_ROOT, stdio: ["ignore", logFile.fd, logFile.fd] },
      );
      child.once("error", (error) => reject(new Error(
        `could not run cargo, which the native draft spec needs to build its phase-server: ${error.message}`,
      )));
      child.once("exit", (code) => resolve(code));
    });
  } finally {
    await logFile.close();
  }
  if (exit !== 0) {
    await setup.info().attach("phase-server-build.log", { path: log });
    const tail = (await readFile(log, "utf8")).trimEnd().split("\n").slice(-LOG_TAIL_LINES).join("\n");
    throw new Error(`cargo build -p phase-server failed (exit ${exit})\n--- last ${LOG_TAIL_LINES} lines ---\n${tail}`);
  }
});
