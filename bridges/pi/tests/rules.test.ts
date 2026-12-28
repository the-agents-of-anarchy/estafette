import assert from "node:assert/strict";
import { readdir, readFile } from "node:fs/promises";
import { basename } from "node:path";
import { test } from "node:test";

const THIS_FILE = basename(import.meta.filename);
const MAKES_A_WAIT_OF_ITS_OWN = /\bonce\(|new Promise\b|withResolvers|AbortSignal\.timeout|setTimeout|"node:child_process"|"node:timers|mkfifo|\bspawn\(|\bexecFile\(/;
const TAKES_A_FAILURE_FOR_SOMETHING = /\.catch\((?!undefinedAt\()|\.then\(.*, (?!unlessTimeRanOut\()\(|\bcatch\b.*\{|assert\.rejects\([^,]*\);/;
const GOES_ON_FROM_ITS_OWN_ACT = /\.send\(|get_state|"prompt"|^\s*await \w+\.askDoctor\(\);|^\s*void |\.catch\(|\(\) => undefined\)/;
const DRIVES_THE_REAL_PI = /^real-pi.*\.test\.ts$/;

/** The files and the lines that a rule passes over, each with its reason. */
type Exempt = Readonly<Record<string, string>>;

const MAY_WAIT: Exempt = {
  [THIS_FILE]: "it names what it looks for",
  "bounded.ts": "it is the home of waits; what each starts is ended at its bound, by the tests beside it",
  "json-lines.ts": "it is the home of a program that speaks in lines, which its owner ends by endProcess or killProcess",
  'bounded.test.ts: import { spawn } from "node:child_process";': "for the line below",
  'bounded.test.ts: const child = spawn(program, parameters, { stdio: ["pipe", "pipe", "ignore"] });':
    "the endings themselves are under test there, so its own handle kills it after the test, by the next line",
  "bounded.test.ts: return new Promise(() => {});": "it is what a wait is to give up",
  'bounded.test.ts: { of: "carol", end: () => new Promise(() => {}) },': "it is what an ending is to give up",
};

const MAY_TAKE_A_FAILURE: Exempt = {
  [THIS_FILE]: "it names what it looks for",
  "bounded.ts": "it is the home of failures: a wait that ran out goes on, or is collected by its name",
  "stand-in-pi.ts: } catch (failure) {": "pi prints it, and the end of every scene wants nothing printed",
  "stand-in-pi.ts: await this.#prepare(text).catch((failure) => this.#print(failure));": "as the line above",
};

/** Gives the lines of the tests that a pattern finds, each behind its file, and leaves out what is exempt. */
async function linesWith(pattern: RegExp, exempt: Exempt, isSearched: (file: string) => boolean = () => true): Promise<string[]> {
  const files = (await readdir(import.meta.dirname)).filter((file) => file.endsWith(".ts") && isSearched(file) && !(file in exempt));
  const found = files.map(async (file) => {
    const lines = (await readFile(`${import.meta.dirname}/${file}`, "utf8")).split("\n");
    return lines.filter((line) => pattern.test(line)).map((line) => `${file}: ${line.trim()}`);
  });
  return (await Promise.all(found)).flat().filter((line) => !(line in exempt));
}

test("no wait, process or pipe is made beside bounded.ts and json-lines.ts, which bound, name and end each", async () => {
  assert.deepEqual(await linesWith(MAKES_A_WAIT_OF_ITS_OWN, MAY_WAIT), []);
});

test("no failure is taken for an answer that was expected, since it may be that of a wait that ran out", async () => {
  assert.deepEqual(await linesWith(TAKES_A_FAILURE_FOR_SOMETHING, MAY_TAKE_A_FAILURE), []);
});

test("a test of the real pi sends and prompts through the helpers of real-pi.ts alone, which wait for the event that shows it was dealt with", async () => {
  assert.deepEqual(await linesWith(GOES_ON_FROM_ITS_OWN_ACT, {}, (file) => DRIVES_THE_REAL_PI.test(file)), []);
});
