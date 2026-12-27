import { existsSync } from "node:fs";
import { rename } from "node:fs/promises";

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

import { until } from "./bounded.ts";

const HANDLED_WITHIN_MS = 30_000;

/** What this extension tells once it begins to handle a run's end. */
export const HANDLES_THE_END = "handling the run's end";

/** Stands in for another extension: where the file `run-end` stands in the home it takes that as `run-ended` and handles a run's end until the file is gone, and on command reloads or goes back to the session's first entry with a summary. */
export default function (pi: ExtensionAPI): void {
  const file = `${process.env["HOME"]}/run-end`;
  pi.on("agent_settled", async (_, { ui }) => {
    if (!existsSync(file)) return;
    const taken = `${file}ed`;
    await rename(file, taken);
    ui.notify(HANDLES_THE_END, "info");
    await until(HANDLED_WITHIN_MS, "the test lets this extension end the run", () => (existsSync(taken) ? undefined : true));
  });
  pi.registerCommand("go-back", {
    handler: async (_, context) => {
      const [first] = context.sessionManager.getBranch().filter(({ type }) => type === "message");
      if (first !== undefined) await context.navigateTree(first.id, { summarize: true });
    },
  });
  pi.registerCommand("reload-now", { handler: (_, context) => context.reload() });
}
