import { existsSync } from "node:fs";
import { unlink } from "node:fs/promises";

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

import { within } from "./bounded.ts";

const HANDLED_WITHIN_MS = 30_000;

/** What this extension asks once it begins to handle a run's end, which it does until it is answered. */
export const ASKS_TO_END = "May the run end?";

/** Stands in for another extension: where the file `run-end` stands in the home it takes that away and handles a run's end until the person answers its question, and on command reloads or goes back to the session's first entry with a summary. */
export default function (pi: ExtensionAPI): void {
  const file = `${process.env["HOME"]}/run-end`;
  pi.on("agent_settled", async (_, { ui }) => {
    if (!existsSync(file)) return;
    await unlink(file);
    await within(HANDLED_WITHIN_MS, "the test lets this extension end the run", (givenUp) => ui.confirm(ASKS_TO_END, "", { signal: givenUp }));
  });
  pi.registerCommand("go-back", {
    handler: async (_, context) => {
      const [first] = context.sessionManager.getBranch().filter(({ type }) => type === "message");
      if (first !== undefined) await context.navigateTree(first.id, { summarize: true });
    },
  });
  pi.registerCommand("reload-now", { handler: (_, context) => context.reload() });
}
