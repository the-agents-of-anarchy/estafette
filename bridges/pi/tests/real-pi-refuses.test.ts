import assert from "node:assert/strict";
import { chmod, readFile } from "node:fs/promises";
import { test } from "node:test";

import { RealHome } from "./real-home.ts";

const FOR_READING_ALONE = 0o400;
const FOR_WRITING_TOO = 0o600;

/** The first pi that keeps in memory no entry that it could not write, by its change log; one before it tells the extension that the message stands. */
const KEEPS_WHAT_IT_WROTE_ALONE = { major: 1, minor: 5 };

/** Tells whether the pi under test keeps an entry in memory though it could not write it. */
async function keepsWhatItCouldNotWrite(): Promise<boolean> {
  const { version } = JSON.parse(await readFile(`${import.meta.dirname}/../node_modules/@earendil-works/pi-coding-agent/package.json`, "utf8")) as { version: string };
  const [major = 0, minor = 0] = version.split(".").map(Number);
  return major < KEEPS_WHAT_IT_WROTE_ALONE.major || (major === KEEPS_WHAT_IT_WROTE_ALONE.major && minor < KEEPS_WHAT_IT_WROTE_ALONE.minor);
}

test("a message that pi could not write into its file of the session is shown and answered once it can, once", async (t) => {
  if (await keepsWhatItCouldNotWrite()) return t.skip("this pi takes the message for kept");
  const home = await RealHome.of(t);
  const pi = home.startPi();
  await pi.call("mcp__estafette__join", { name: "ben", new: true });
  const anna = await home.member("anna");
  await pi.answers({ from: anna, to: "ben", body: "good morning" });
  const file = await pi.sessionFile();

  await chmod(file, FOR_READING_ALONE);
  await anna.sendToTheExtension("ben", "which branch?");
  await pi.tellsOfFailure("EACCES");
  assert.deepEqual(await pi.bodiesOfPeers(), ["good morning"]);
  const shown = pi.shown("which branch?");
  await chmod(file, FOR_WRITING_TOO);
  await (await shown)("agent_settled");

  assert.deepEqual(await pi.bodiesOfPeers(), ["good morning", "which branch?"]);
});
