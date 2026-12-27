import assert from "node:assert/strict";
import { readdir, readFile } from "node:fs/promises";
import { basename } from "node:path";
import { test } from "node:test";

const HOMES_OF_WAITS = ["bounded.ts", "bounded.test.ts", "json-lines.ts", basename(import.meta.filename)];
const MAKES_A_WAIT_OF_ITS_OWN = /\bonce\(|new Promise\b|withResolvers|AbortSignal\.timeout|setTimeout|"node:child_process"|"node:timers|mkfifo/;
const DRIVES_THE_REAL_PI = /^real-pi.*\.test\.ts$/;
const GOES_ON_FROM_ITS_OWN_ACT = /\.send\(|get_state|"prompt"|^\s*await \w+\.askDoctor\(\);|^\s*void |\.catch\(|\(\) => undefined\)/;

/** Gives the lines of the tests' files that a pattern finds, each with its place. */
async function linesWith(pattern: RegExp, isSearched: (file: string) => boolean): Promise<string[]> {
  const files = (await readdir(import.meta.dirname)).filter((file) => file.endsWith(".ts") && isSearched(file));
  const found = files.map(async (file) => {
    const lines = (await readFile(`${import.meta.dirname}/${file}`, "utf8")).split("\n");
    return lines.flatMap((line, index) => (pattern.test(line) ? [`${file}:${index + 1}: ${line.trim()}`] : []));
  });
  return (await Promise.all(found)).flat();
}

test("no wait, process or pipe is made beside bounded.ts and json-lines.ts, which bound and name each", async () => {
  assert.deepEqual(await linesWith(MAKES_A_WAIT_OF_ITS_OWN, (file) => !HOMES_OF_WAITS.includes(file)), []);
});

test("a test of the real pi sends and prompts through the helpers of real-pi.ts alone, which wait for the event that shows it was dealt with", async () => {
  assert.deepEqual(await linesWith(GOES_ON_FROM_ITS_OWN_ACT, (file) => DRIVES_THE_REAL_PI.test(file)), []);
});
