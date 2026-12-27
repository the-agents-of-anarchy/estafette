import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

/** What this extension tells once it begins to handle a run's end. */
export const HANDLES_THE_END = "handling the run's end";

/** Stands in for another extension: it handles a run's end for as long as the pipe `run-end` in the home gives nothing, and reloads on command. */
export default function (pi: ExtensionAPI): void {
  const pipe = `${process.env["HOME"]}/run-end`;
  pi.on("agent_settled", async (_, { ui }) => {
    if (!existsSync(pipe)) return;
    ui.notify(HANDLES_THE_END, "info");
    await readFile(pipe);
  });
  pi.registerCommand("reload-now", { handler: (_, context) => context.reload() });
}
