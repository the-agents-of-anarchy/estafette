import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { constants } from "node:fs";
import { mkdtemp, open, rm } from "node:fs/promises";
import { type TestContext, test } from "node:test";

import { endProcess, failuresOfEndings, Happening, killProcess, makePipe, run, until, within, writeIntoPipe } from "./bounded.ts";

const SOON_MS = 300;
const LATER_MS = 2_000;
const LONG_ENOUGH_MS = 10_000;
const LONG_TEXT = "x".repeat(1_000_000);
const LARGEST_PIPE_OF_LINUX_BYTES = 1_048_576;
const MORE_THAN_A_PIPE_HOLDS = "x".repeat(4 * LARGEST_PIPE_OF_LINUX_BYTES);
const IGNORES_THE_END_OF_ITS_INPUT = "process.on('SIGTERM', () => {}); setInterval(() => {}, 1000); console.log(process.pid)";

/** Makes a named pipe in a scratch directory that goes with the test. */
async function pipeOf(t: TestContext): Promise<string> {
  const directory = await mkdtemp("/tmp/estafette-pi-");
  t.after(() => rm(directory, { recursive: true }));
  await makePipe(LONG_ENOUGH_MS, `${directory}/pipe`);
  return `${directory}/pipe`;
}

/** Wants no process left that has this text on its command line. */
async function wantNoneLeftWith(text: string): Promise<void> {
  const processes = await run(LONG_ENOUGH_MS, "the list of processes", ["ps", "-A", "-o", "pid=,args="]);
  assert.deepEqual(processes.split("\n").filter((line) => line.includes(text)), []);
}

/** Starts a program that goes on past the end of its input, and gives it once it runs. */
async function stubborn() {
  const child = spawn(process.execPath, ["-e", IGNORES_THE_END_OF_ITS_INPUT], { stdio: ["pipe", "pipe", "ignore"] });
  await within(LONG_ENOUGH_MS, "the stubborn program runs", async () => child.stdout.iterator().next());
  return child;
}

test("a wait that runs out names what it waited for and tells what it started to end", async () => {
  let isToldToEnd = false;
  const waiting = within(SOON_MS, "a word of anna's", (givenUp) => {
    givenUp.addEventListener("abort", () => (isToldToEnd = true));
    return new Promise(() => {});
  });

  await assert.rejects(waiting, { message: `not within ${SOON_MS} ms: a word of anna's` });
  assert.ok(isToldToEnd);
});

test("a question that is answered at once and never as wanted is given up too", async () => {
  await assert.rejects(until(SOON_MS, "a word of anna's", () => undefined), { message: `not within ${SOON_MS} ms: a word of anna's` });
});

test("what happens before it is waited for is not missed", async () => {
  const happening = new Happening();
  happening.happen();

  await happening.within(LONG_ENOUGH_MS, "what happened");
});

test("a program that does not end is given up, and nothing is left of it", async (t) => {
  const pipe = await pipeOf(t);

  await assert.rejects(run(SOON_MS, "the word of ben", ["cat", pipe]), { message: `not within ${SOON_MS} ms: the word of ben` });
  await wantNoneLeftWith(pipe);
});

test("a pipe that nobody reads is given up, and nothing goes on writing into it", async (t) => {
  const pipe = await pipeOf(t);

  await assert.rejects(writeIntoPipe(SOON_MS, "ben reads", pipe, "a word"), { message: `not within ${SOON_MS} ms: ben reads` });
  await wantNoneLeftWith(pipe);
});

test("a pipe whose reader holds it and reads no further is given up, however long the text", async (t) => {
  const pipe = await pipeOf(t);
  const reader = await open(pipe, constants.O_RDWR | constants.O_NONBLOCK);
  t.after(() => reader.close());
  const firstByte = () => reader.read(Buffer.alloc(1)).then(() => true, () => undefined);

  const givenUp = assert.rejects(writeIntoPipe(LATER_MS, "ben reads", pipe, MORE_THAN_A_PIPE_HOLDS), { message: `not within ${LATER_MS} ms: ben reads` });
  await until(LONG_ENOUGH_MS, "the writer has begun", firstByte);
  await givenUp;
  await wantNoneLeftWith(pipe);
});

test("a long text goes through a pipe whole", async (t) => {
  const pipe = await pipeOf(t);
  const read = run(LONG_ENOUGH_MS, "the long word", ["cat", pipe]);

  await writeIntoPipe(LONG_ENOUGH_MS, "ben reads", pipe, LONG_TEXT);

  assert.equal(await read, LONG_TEXT);
});

test("a process that outlives the end of its input is killed, and the failure names its command line", async () => {
  const child = await stubborn();

  await assert.rejects(endProcess(child, SOON_MS), ({ message }: Error) => message.startsWith(`not within ${SOON_MS} ms: the exit of \`${process.execPath} -e `));
  assert.equal(child.signalCode, "SIGKILL");
});

test("a process that was killed has ended by the time the kill is over, and a second kill waits for nothing", async () => {
  const child = await stubborn();

  await killProcess(child, LONG_ENOUGH_MS);
  assert.equal(child.signalCode, "SIGKILL");
  await killProcess(child, SOON_MS);
});

test("every ending is tried, the latest first, though one fails and one never ends", async () => {
  const ended: string[] = [];

  const failures = await failuresOfEndings(SOON_MS / 3, [
    { of: "anna", end: () => ended.push("anna") },
    { of: "ben", end: () => Promise.reject(new Error("ben fails")) },
    { of: "carol", end: () => new Promise(() => {}) },
    { of: "dora", end: () => ended.push("dora") },
  ]);

  assert.deepEqual(ended, ["dora", "anna"]);
  assert.deepEqual(failures, [`Error: not within ${SOON_MS} ms: the end of carol`, "Error: ben fails"]);
});
