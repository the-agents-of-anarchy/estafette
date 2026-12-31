import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { constants } from "node:fs";
import { mkdtemp, open, rm } from "node:fs/promises";
import { type TestContext, test } from "node:test";

import { endOfProcess, failuresOfEndings, Happening, hasExited, killWithAllItStarted, makePipe, nextEvent, run, StartedProgram, undefinedAt, until, wantFailure, within, writeIntoPipe } from "./bounded.ts";
import { JsonLines } from "./json-lines.ts";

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

/** Gives the processes that have this text on their command line. */
async function leftWith(text: string): Promise<string[]> {
  const processes = await run(LONG_ENOUGH_MS, "the list of processes", ["ps", "-A", "-o", "pid=,args="]);
  return processes.split("\n").filter((line) => line.includes(text));
}

/** Wants no process left that has this text on its command line. */
async function wantNoneLeftWith(text: string): Promise<void> {
  assert.deepEqual(await leftWith(text), []);
}

/** Wants a process left that has this text on its command line. */
async function wantLeftWith(text: string): Promise<void> {
  assert.notDeepEqual(await leftWith(text), []);
}

/** The command line of a program that ends with its input and leaves another, which goes on until somebody has written into the pipe. */
const LEAVES_A_READER_OF = (pipe: string): [string, ...string[]] => ["sh", "-c", 'cat "$0" > /dev/null & echo "$!"; exec cat > /dev/null', pipe];

/** Starts a program, which is killed with all it started after the test however that ends, and gives it once it has said a word. */
async function started(t: TestContext, [program, ...parameters]: readonly [string, ...string[]]) {
  const child = spawn(program, parameters, { stdio: ["pipe", "pipe", "ignore"] });
  t.after(() => (hasExited(child) ? undefined : killWithAllItStarted(LONG_ENOUGH_MS, child.pid!)));
  await nextEvent(LONG_ENOUGH_MS, `\`${program}\` runs`, child.stdout, "data");
  return child;
}

/** Starts a program that goes on past the end of its input. */
const stubborn = (t: TestContext) => started(t, [process.execPath, "-e", IGNORES_THE_END_OF_ITS_INPUT]);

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
  const firstByte = () => reader.read(Buffer.alloc(1)).then(() => true).catch(undefinedAt("EAGAIN"));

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

test("a process that outlives the end of its input is killed, and the failure names its command line", async (t) => {
  const child = await stubborn(t);

  await assert.rejects(new StartedProgram(child, SOON_MS).end(), ({ message }: Error) => message.startsWith(`not within ${SOON_MS} ms: the exit of \`${process.execPath} -e `));
  assert.equal(child.signalCode, "SIGKILL");
});

test("a process that was killed has ended by the time the kill is over, and a second kill waits for nothing", async (t) => {
  const child = await stubborn(t);

  await new StartedProgram(child, LONG_ENOUGH_MS).kill();
  assert.equal(child.signalCode, "SIGKILL");
  await new StartedProgram(child, SOON_MS).kill();
});

test("the end of a process is over once each program that it had started has ended, which goes on past it", async (t) => {
  const pipe = await pipeOf(t);
  const child = await started(t, LEAVES_A_READER_OF(pipe));
  let isOver = false;

  const exited = nextEvent(LONG_ENOUGH_MS, "the exit of the process", child, "exit");
  const ending = new StartedProgram(child, LONG_ENOUGH_MS).end().then(() => (isOver = true));
  await exited;
  await wantLeftWith(pipe);
  assert.ok(!isOver);

  await writeIntoPipe(LONG_ENOUGH_MS, "the program that was left reads", pipe, "a word");
  await ending;
  await wantNoneLeftWith(pipe);
});

test("a program that was killed leaves what it had started, whose end the end of that program waits for", async (t) => {
  const pipe = await pipeOf(t);
  const [program, ...parameters] = LEAVES_A_READER_OF(pipe);
  const lines = new JsonLines(LONG_ENOUGH_MS, [program, ...parameters], { errors: "ignore" });
  t.after(() => lines.end());
  await lines.next("the program has started another", 0, () => true);
  let isOver = false;

  await lines.kill();
  const ending = lines.end().then(() => (isOver = true));
  await wantLeftWith(pipe);
  assert.ok(!isOver);

  await writeIntoPipe(LONG_ENOUGH_MS, "the program that was left reads", pipe, "a word");
  await ending;
  await wantNoneLeftWith(pipe);
});

test("what a program had started and runs on past the bound is killed, and each is told by its name", async (t) => {
  const pipe = await pipeOf(t);
  const child = await started(t, ["sh", "-c", 'cat "$0" & cat "$0" & echo started; exec cat > /dev/null', pipe]);

  await assert.rejects(new StartedProgram(child, SOON_MS).end(), /^Error: (?:not within \d+ ms: cat \(process \d+\) has ended, which is killed(?:; |$)){2}$/);
  await wantNoneLeftWith(pipe);
});

test("a look for what a program had started that fails is told, and the program is ended all the same", async (t) => {
  const child = await stubborn(t);
  const path = process.env["PATH"];
  t.after(() => (process.env["PATH"] = path));
  process.env["PATH"] = "/nowhere";

  await assert.rejects(new StartedProgram(child, LONG_ENOUGH_MS).kill(), { message: "spawn ps ENOENT" });

  assert.equal(child.signalCode, "SIGKILL");
});

test("a process that goes on is killed by the wait for its end, which still names it", async (t) => {
  const { pid } = await stubborn(t);

  await assert.rejects(endOfProcess(SOON_MS, pid!), { message: `not within ${SOON_MS} ms: process ${pid} has ended, which is killed` });
  await endOfProcess(LONG_ENOUGH_MS, pid!);
});

test("what a process started goes with it where it has to be killed", async (t) => {
  const pipe = await pipeOf(t);
  const child = await started(t, ["sh", "-c", 'cat "$0" & echo "$!"; wait', pipe]);

  await assert.rejects(new StartedProgram(child, SOON_MS).end(), /the exit of `sh -c /);
  await wantNoneLeftWith(pipe);
});

test("an expected failure is known by its words, and a wait that ran out is never one", async () => {
  await wantFailure(/^refused$/, Promise.reject(new Error("refused")));
  await assert.rejects(wantFailure(/^refused$/, Promise.reject(new Error("ended"))), { name: "AssertionError" });
  await assert.rejects(wantFailure(/^refused$/, Promise.resolve()), { name: "AssertionError" });
  await assert.rejects(wantFailure(/^refused$/, until(SOON_MS, "a word of anna's", () => undefined)), { message: `not within ${SOON_MS} ms: a word of anna's` });
});

test("every ending is tried, the latest first, though one fails and one never ends", async () => {
  const ended: string[] = [];

  const failures = await failuresOfEndings(SOON_MS, [
    { of: "anna", end: () => ended.push("anna") },
    { of: "ben", end: () => Promise.reject(new Error("ben fails")) },
    { of: "carol", end: () => new Promise(() => {}) },
    { of: "dora", end: () => ended.push("dora") },
  ]);

  assert.deepEqual(ended, ["dora", "anna"]);
  assert.equal(failures.length, 2);
  assert.match(failures[0]!, /^Error: not within \d+ ms: the end of carol$/);
  assert.equal(failures[1], "Error: ben fails");
});
