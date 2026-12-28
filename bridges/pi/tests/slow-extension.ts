import { existsSync } from "node:fs";
import { unlink } from "node:fs/promises";

import type { ExtensionAPI, ExtensionCommandContext, ExtensionContext } from "@earendil-works/pi-coding-agent";

import { within } from "./bounded.ts";

const HANDLED_WITHIN_MS = 30_000;

/** The files in the home that have this extension handle what pi tells while a run could still go on, and once it is over. */
export const HOLDS_THE_CLOSE = "run-close";
export const HOLDS_THE_END = "run-end";

/** What this extension asks while a run could still go on, and what once it is over; it handles either until it is answered. */
export const ASKS_TO_CLOSE = "May the run close?";
export const ASKS_TO_END = "May the run end?";

/** Stands in for another extension: where one of its files stands in the home it takes that away and handles that end of a run until the person answers its question, and on command reloads, goes back in the tree to before the last prompt at the next end it handles, or goes back to the session's first entry with a summary. */
export default function (pi: ExtensionAPI): void {
  let leaver: ExtensionCommandContext | undefined;
  /** Handles one end of a run until the person answers, where the file of that name asks for it. */
  const holdUntilAnswered = async (name: string, question: string, ui: ExtensionContext["ui"]) => {
    const file = `${process.env["HOME"]}/${name}`;
    if (!existsSync(file)) return;
    await unlink(file);
    await within(HANDLED_WITHIN_MS, `the test answers "${question}"`, (givenUp) => ui.confirm(question, "", { signal: givenUp }));
  };
  pi.on("agent_before_settle", (_, { ui }) => holdUntilAnswered(HOLDS_THE_CLOSE, ASKS_TO_CLOSE, ui));
  pi.on("agent_settled", async (_, { ui }) => {
    const prompt = leaver?.sessionManager.getBranch().findLast((entry) => entry.type === "message" && entry.message.role === "user");
    if (prompt !== undefined) await leaver?.navigateTree(prompt.id);
    leaver = undefined;
    await holdUntilAnswered(HOLDS_THE_END, ASKS_TO_END, ui);
  });
  pi.registerCommand("go-back-at-the-end", {
    handler: async (_, context) => {
      leaver = context;
    },
  });
  pi.registerCommand("go-back", {
    handler: async (_, context) => {
      const [first] = context.sessionManager.getBranch().filter(({ type }) => type === "message");
      if (first !== undefined) await context.navigateTree(first.id, { summarize: true });
    },
  });
  pi.registerCommand("reload-now", { handler: (_, context) => context.reload() });
}
