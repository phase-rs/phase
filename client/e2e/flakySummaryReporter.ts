import { appendFileSync } from "node:fs";

import type { FullConfig, Reporter, Suite } from "@playwright/test/reporter";

/** Lists the tests that passed only on a retry in the GitHub job summary. */
export default class FlakySummaryReporter implements Reporter {
  private suite!: Suite;

  onBegin(_config: FullConfig, suite: Suite) {
    this.suite = suite;
  }

  onEnd() {
    const flaky = this.suite.allTests().filter((test) => test.outcome() === "flaky");
    const summary = process.env.GITHUB_STEP_SUMMARY;
    if (!summary || flaky.length === 0) return;
    const rows = flaky.map((test) => {
      const [, , file, ...titles] = test.titlePath();
      return `- \`${file}\` ${titles.join(" › ")} (passed on attempt ${test.results.length})\n`;
    });
    appendFileSync(summary, `### Flaky browser tests: ${flaky.length}\n\n${rows.join("")}`);
  }
}
