import { existsSync } from "node:fs";
import { readFile, rename } from "node:fs/promises";

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

/** What this extension tells once it begins to handle a run's end. */
export const HANDLES_THE_END = "handling the run's end";

/** Stands in for another extension: it takes the pipe `run-end` in the home as `run-ended` and handles a run's end for as long as that gives nothing, and on command reloads or goes back to the session's first entry with a summary. */
export default function (pi: ExtensionAPI): void {
  const pipe = `${process.env["HOME"]}/run-end`;
  pi.on("agent_settled", async (_, { ui }) => {
    if (!existsSync(pipe)) return;
    const taken = `${pipe}ed`;
    await rename(pipe, taken);
    ui.notify(HANDLES_THE_END, "info");
    await readFile(taken);
  });
  pi.registerCommand("go-back", {
    handler: async (_, context) => {
      const [first] = context.sessionManager.getBranch().filter(({ type }) => type === "message");
      if (first !== undefined) await context.navigateTree(first.id, { summarize: true });
    },
  });
  pi.registerCommand("reload-now", { handler: (_, context) => context.reload() });
}
