import assert from "node:assert/strict";
import { type ChildProcess, execFile, type ExecFileOptions } from "node:child_process";
import { type EventEmitter, once } from "node:events";
import { rename } from "node:fs/promises";
import { createServer } from "node:net";
import { basename } from "node:path";
import { setImmediate as nextTurnOfTheLoop } from "node:timers/promises";
import { promisify } from "node:util";

const KILLED = "SIGKILL";
const ASKS_WHETHER_IT_RUNS = 0;
const NO_SUCH_PROCESS = "ESRCH";
const WRITES_ITS_INPUT_INTO_A_FILE = 'process.stdin.pipe(require("node:fs").createWriteStream(process.argv[1]))';
/** How many times the bound of one wait an ending may take, which may wait for the list of what the program started, for its exit, and for the end of what it left, and in each of the last two for the list again and for the end by a kill, with one to spare so that the wait inside names itself first. */
const WAITS_OF_AN_ENDING = 8;

/** One thing that a test started, by the words that name it where it does not end. */
export interface Ending {
  readonly of: string;
  readonly end: () => unknown;
}

/** The failure of a wait that ran out, which is never what a test expects of what it waited for. */
class NotInTime extends Error {
  constructor(milliseconds: number, description: string) {
    super(`not within ${milliseconds} ms: ${description}`);
  }
}

/** Waits for what is awaited, and fails naming it where it does not come in time, by when the signal it is handed has aborted. */
export async function within<Value>(milliseconds: number, description: string, wait: (givenUp: AbortSignal) => Promise<Value>): Promise<Value> {
  const patience = new AbortController();
  const failure = new NotInTime(milliseconds, description);
  const failed = new Promise<never>((_, fail) => patience.signal.addEventListener("abort", () => fail(failure)));
  const timer = setTimeout(() => patience.abort(failure), milliseconds);
  try {
    return await Promise.race([failed, wait(patience.signal)]);
  } finally {
    clearTimeout(timer);
  }
}

/** Asks again and again until there is an answer, and fails naming what was asked for. */
export function until<Answer>(milliseconds: number, description: string, ask: () => Promise<Answer | undefined> | Answer | undefined): Promise<Answer> {
  return within(milliseconds, description, async (givenUp) => {
    for (;;) {
      const answer = await ask();
      if (answer !== undefined) return answer;
      await nextTurnOfTheLoop(undefined, { signal: givenUp });
    }
  });
}

/** Looks now and after each such event until there is something to see, and fails naming what was looked for. */
export function seenAtAnEvent<Seen>(milliseconds: number, description: string, emitter: EventEmitter, event: string, look: () => Seen | undefined): Promise<Seen> {
  return within(milliseconds, description, async (givenUp) => {
    for (;;) {
      const seen = look();
      if (seen !== undefined) return seen;
      await once(emitter, event, { signal: givenUp });
    }
  });
}

/** Waits for the next such event and gives what it carries, and fails naming what it stands for. */
export function nextEvent(milliseconds: number, description: string, emitter: EventEmitter, event: string): Promise<unknown[]> {
  return within(milliseconds, description, (givenUp) => once(emitter, event, { signal: givenUp }));
}

/** Gives what a failure stands for, but lets that of a wait that ran out go on. */
export function unlessTimeRanOut<Meaning>(meaningOf: (failure: Error) => Meaning): (failure: Error) => Meaning {
  return (failure) => {
    if (failure instanceof NotInTime) throw failure;
    return meaningOf(failure);
  };
}

/** Takes a failure with this code of the system for no answer, and lets any other go on. */
export function undefinedAt(code: string): (failure: NodeJS.ErrnoException) => undefined {
  return (failure) => {
    if (failure.code !== code) throw failure;
    return undefined;
  };
}

/** Wants what is awaited to fail with these words, and lets a wait that ran out go on as what it is. */
export async function wantFailure(words: RegExp, awaited: Promise<unknown>): Promise<void> {
  assert.match(await awaited.then(() => "no failure", unlessTimeRanOut(({ message }) => message)), words);
}

/** Something that happens once in a test, for which others wait. */
export class Happening {
  /** Tells whoever waits that it happened. */
  happen = (): void => {};
  readonly #happened = new Promise<void>((happen) => (this.happen = happen));

  /** Waits until it happened, and fails naming it. */
  within(milliseconds: number, description: string): Promise<void> {
    return within(milliseconds, description, () => this.#happened);
  }
}

/** Runs a program to its end with a text as its input and gives its output, and kills it with all it started and fails naming it where it does not end in time. */
export async function run(
  milliseconds: number,
  description: string,
  [program, ...parameters]: readonly [string, ...string[]],
  { input = "", ...options }: Pick<ExecFileOptions, "env" | "cwd"> & { input?: string } = {},
): Promise<string> {
  const running = promisify(execFile)(program, parameters, options);
  running.child.stdin!.on("error", () => running.child.kill(KILLED)).end(input);
  return within(milliseconds, description, async () => (await running).stdout).catch((failure: Error) =>
    failure instanceof NotInTime ? giveUpOn(milliseconds, running.child.pid!, failure) : Promise.reject(failure),
  );
}

/** Makes a named pipe. */
export async function makePipe(milliseconds: number, pipe: string): Promise<void> {
  await run(milliseconds, `the pipe ${pipe} is made`, ["mkfifo", pipe]);
}

/** Leaves at a path what a killed server leaves there, a socket that nobody listens at, which is bound beside it since closing a listener removes the file it was bound to. */
export async function leaveDeadSocket(milliseconds: number, path: string): Promise<void> {
  const listener = createServer();
  const beside = `${path}.beside`;
  const listening = nextEvent(milliseconds, `a socket is bound at ${beside}`, listener, "listening");
  listener.listen(beside);
  await listening;
  await rename(beside, path);
  const closed = nextEvent(milliseconds, `the listener for ${path} is closed`, listener, "close");
  listener.close();
  await closed;
}

/** Writes a whole text into a named pipe, by a program of node's since some a system brings end well at a full pipe, and fails naming the wait where nothing reads it in time. */
export async function writeIntoPipe(milliseconds: number, description: string, pipe: string, text: string): Promise<void> {
  await run(milliseconds, description, [process.execPath, "-e", WRITES_ITS_INPUT_INTO_A_FILE, pipe], { input: text });
}

/** The one way to end a program that a test started: with each program that it had started, waited for and told by its name where it runs on. */
export class StartedProgram {
  readonly #process: ChildProcess;
  readonly #milliseconds: number;
  /** Each program that it had started, as the look before its end saw them. */
  readonly #left: Listed[] = [];

  constructor(process: ChildProcess, milliseconds: number) {
    this.#process = process;
    this.#milliseconds = milliseconds;
  }

  /** Kills the program as a crash does and waits until it has exited, what it had started running on until the end of this. */
  async kill(): Promise<void> {
    await this.#exitedBy(() => this.#process.kill(KILLED));
  }

  /** Closes the program's input where it still runs, waits until it and each program that it had started have ended, and kills with all it started and fails naming each that does not end in time. */
  async end(): Promise<void> {
    const [exited] = await Promise.allSettled([this.#exitedBy(() => this.#process.stdin!.end())]);
    failWithEach([exited, ...(await Promise.allSettled(this.#left.map((each) => endOf(this.#milliseconds, each))))]);
  }

  /** Notes what the program has started, and waits until it has exited by an act, which is done though the look failed. */
  async #exitedBy(act: () => unknown): Promise<void> {
    if (hasExited(this.#process)) return;
    const [seen] = await Promise.allSettled([descendantsOf(this.#milliseconds, this.#process.pid!)]);
    if (seen.status === "fulfilled") this.#left.push(...seen.value);
    const [exited] = await Promise.allSettled([this.#exitAfter(act)]);
    failWithEach([seen, exited]);
  }

  /** Does the act unless the program has exited meanwhile, and waits for its exit, killing it with all it started and failing by its command line where that does not come in time. */
  async #exitAfter(act: () => unknown): Promise<void> {
    if (hasExited(this.#process)) return;
    act();
    await nextEvent(this.#milliseconds, `the exit of ${commandLineOf(this.#process)}, which is killed`, this.#process, "exit").catch((failure: Error) =>
      giveUpOn(this.#milliseconds, this.#process.pid!, failure),
    );
  }
}

/** Waits until a process that may be no child of this one has ended, and kills it with all it started and fails naming it where it does not end in time. */
export async function endOfProcess(milliseconds: number, pid: number): Promise<void> {
  await endOf(milliseconds, { pid, named: `process ${pid}` });
}

/** Waits until a process has ended, and kills it with all it started and fails by its name where it does not end in time. */
async function endOf(milliseconds: number, { pid, named }: Listed): Promise<void> {
  await until(milliseconds, `${named} has ended, which is killed`, () => hasEnded(pid)).catch((failure: Error) => giveUpOn(milliseconds, pid, failure));
}

/** Kills a process with all it started and waits until each has ended, tries each though one fails, and tells of every one that did. */
export async function killWithAllItStarted(milliseconds: number, pid: number): Promise<void> {
  const [listed] = await Promise.allSettled([descendantsOf(milliseconds, pid)]);
  const family = [{ pid, named: `process ${pid}` }, ...(listed.status === "fulfilled" ? listed.value : [])];
  const ended = await Promise.allSettled(
    family.map(async (each) => {
      signalReaches(each.pid, KILLED);
      await until(milliseconds, `${each.named} has ended by a kill`, () => hasEnded(each.pid));
    }),
  );
  failWithEach([listed, ...ended]);
}

/** Fails with the words of every step that failed, and passes where none did. */
function failWithEach(steps: readonly PromiseSettledResult<unknown>[]): void {
  const failures = steps.flatMap((step) => (step.status === "rejected" ? [withItsCause((step.reason as Error).message, step.reason)] : []));
  if (failures.length > 0) throw new Error(failures.join("; "));
}

/** Adds to the words of a failure what failed while it was dealt with. */
function withItsCause(words: string, { cause }: Error): string {
  return cause === undefined ? words : `${words}, and meanwhile: ${cause}`;
}

/** Ends the process whose wait gave up, and goes on with the failure of that wait, to which what failed meanwhile is added as its cause. */
async function giveUpOn(milliseconds: number, pid: number, failure: Error): Promise<never> {
  await killWithAllItStarted(milliseconds, pid).catch((meanwhile: unknown) => (failure.cause = meanwhile));
  throw failure;
}

/** Ends what was started, the latest first and each within a bound, whichever fails, and gives what each failed with. */
export async function failuresOfEndings(milliseconds: number, endings: readonly Ending[]): Promise<string[]> {
  const failures: string[] = [];
  for (const { of, end } of endings.toReversed()) {
    await within(WAITS_OF_AN_ENDING * milliseconds, `the end of ${of}`, async () => end()).catch((failure: Error) =>
      failures.push(withItsCause(String(failure), failure)),
    );
  }
  return failures;
}

/** Tells whether a child of this process has ended. */
export function hasExited({ exitCode, signalCode }: ChildProcess): boolean {
  return exitCode !== null || signalCode !== null;
}

/** Names a child of this process by its command line. */
export function commandLineOf({ spawnargs }: ChildProcess): string {
  return `\`${spawnargs.join(" ")}\``;
}

/** A process by its id, with the name that a failure tells it by. */
interface Listed {
  readonly pid: number;
  readonly named: string;
}

/** Gives the processes that a process started and that those started, a parent before its children. */
async function descendantsOf(milliseconds: number, pid: number): Promise<Listed[]> {
  const { stdout } = await within(milliseconds, "the list of processes", (givenUp) =>
    promisify(execFile)("ps", ["-A", "-o", "pid=,ppid=,comm="], { signal: givenUp, killSignal: KILLED }),
  );
  const processes = stdout.trim().split("\n").map((line) => {
    const [id, startedBy, ...program] = line.trim().split(/\s+/);
    return { pid: Number(id), startedBy: Number(startedBy), named: `${basename(program.join(" "))} (process ${id})` };
  });
  const started = processes.filter(({ startedBy }) => startedBy === pid);
  for (const parent of started) started.push(...processes.filter(({ startedBy }) => startedBy === parent.pid));
  return started;
}

/** Tells `true` once there is no process of this id, and nothing before. */
function hasEnded(pid: number): true | undefined {
  return signalReaches(pid, ASKS_WHETHER_IT_RUNS) ? undefined : true;
}

/** Sends a signal to a process, and tells whether there is one of this id. */
function signalReaches(pid: number, signal: NodeJS.Signals | 0): boolean {
  try {
    return process.kill(pid, signal);
  } catch (failure) {
    if ((failure as NodeJS.ErrnoException).code !== NO_SUCH_PROCESS) throw failure;
    return false;
  }
}
