import { existsSync } from "node:fs";
import { unlink } from "node:fs/promises";

import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";

import { within } from "./bounded.ts";

const HANDLED_WITHIN_MS = 30_000;

/** What this extension asks while a run could still go on, and what once it is over; it handles either until it is answered. */
export const ASKS_TO_CLOSE = "May the run close?";
export const ASKS_TO_END = "May the run end?";

/** Stands in for another extension: where the file `run-close` or `run-end` stands in the home it takes that away and handles what pi tells before or at a run's end until the person answers its question, and on command reloads or goes back to the session's first entry with a summary. */
export default function (pi: ExtensionAPI): void {
  const holdUntilAnswered = async (name: string, question: string, ui: ExtensionContext["ui"]) => {
    const file = `${process.env["HOME"]}/${name}`;
    if (!existsSync(file)) return;
    await unlink(file);
    await within(HANDLED_WITHIN_MS, `the test answers "${question}"`, (givenUp) => ui.confirm(question, "", { signal: givenUp }));
  };
  pi.on("agent_before_settle", (_, { ui }) => holdUntilAnswered("run-close", ASKS_TO_CLOSE, ui));
  pi.on("agent_settled", (_, { ui }) => holdUntilAnswered("run-end", ASKS_TO_END, ui));
  pi.registerCommand("go-back", {
    handler: async (_, context) => {
      const [first] = context.sessionManager.getBranch().filter(({ type }) => type === "message");
      if (first !== undefined) await context.navigateTree(first.id, { summarize: true });
    },
  });
  pi.registerCommand("reload-now", { handler: (_, context) => context.reload() });
}
