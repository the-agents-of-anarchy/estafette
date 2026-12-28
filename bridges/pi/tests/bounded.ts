import { type ChildProcess, execFile, type ExecFileOptions } from "node:child_process";
import { type EventEmitter, once } from "node:events";
import { setImmediate as nextTurnOfTheLoop } from "node:timers/promises";
import { promisify } from "node:util";

const KILLED = "SIGKILL";
const WRITES_ITS_INPUT_INTO_A_FILE = 'process.stdin.pipe(require("node:fs").createWriteStream(process.argv[1]))';
/** How many times the bound of one wait an ending may take, which may wait for an exit and then for the end by a kill. */
const WAITS_OF_AN_ENDING = 3;

/** One thing that a test started, by the words that name it where it does not end. */
export interface Ending {
  readonly of: string;
  readonly end: () => unknown;
}

/** Waits for what is awaited, and fails naming it where it does not come in time, by when the signal it is handed has aborted. */
export async function within<Value>(milliseconds: number, description: string, wait: (givenUp: AbortSignal) => Promise<Value>): Promise<Value> {
  const patience = new AbortController();
  const failure = new Error(`not within ${milliseconds} ms: ${description}`);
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

/** Runs a program to its end with a text as its input and gives its output, and kills it and fails naming it where it does not end in time. */
export function run(
  milliseconds: number,
  description: string,
  [program, ...parameters]: readonly [string, ...string[]],
  { input = "", ...options }: Pick<ExecFileOptions, "env" | "cwd"> & { input?: string } = {},
): Promise<string> {
  return within(milliseconds, description, async (givenUp) => {
    const running = promisify(execFile)(program, parameters, { ...options, signal: givenUp, killSignal: KILLED });
    running.child.stdin!.on("error", () => running.child.kill(KILLED)).end(input);
    return (await running).stdout;
  });
}

/** Makes a named pipe. */
export async function makePipe(milliseconds: number, pipe: string): Promise<void> {
  await run(milliseconds, `the pipe ${pipe} is made`, ["mkfifo", pipe]);
}

/** Writes a whole text into a named pipe, by a program of node's since some a system brings end well at a full pipe, and fails naming the wait where nothing reads it in time. */
export async function writeIntoPipe(milliseconds: number, description: string, pipe: string, text: string): Promise<void> {
  await run(milliseconds, description, [process.execPath, "-e", WRITES_ITS_INPUT_INTO_A_FILE, pipe], { input: text });
}

/** Ends a process by closing its input, and kills it and fails naming its command line where it does not exit in time. */
export async function endProcess(child: ChildProcess, milliseconds: number): Promise<void> {
  if (hasExited(child)) return;
  child.stdin!.end();
  await nextEvent(milliseconds, `the exit of ${commandLineOf(child)}, which is killed`, child, "exit").catch(async (failure: unknown) => {
    await killProcess(child, milliseconds);
    throw failure;
  });
}

/** Kills a process as a crash does, and waits until it has ended. */
export async function killProcess(child: ChildProcess, milliseconds: number): Promise<void> {
  if (hasExited(child)) return;
  child.kill(KILLED);
  await nextEvent(milliseconds, `the end of ${commandLineOf(child)} by a kill`, child, "exit");
}

/** Waits until a process that may be no child of this one has ended. */
export async function endOfProcess(milliseconds: number, pid: number): Promise<void> {
  await until(milliseconds, `process ${pid} has ended`, () => (runs(pid) ? undefined : true));
}

/** Ends what was started, the latest first and each within a bound, whichever fails, and gives what each failed with. */
export async function failuresOfEndings(milliseconds: number, endings: readonly Ending[]): Promise<string[]> {
  const failures: string[] = [];
  for (const { of, end } of endings.toReversed()) {
    await within(WAITS_OF_AN_ENDING * milliseconds, `the end of ${of}`, async () => end()).catch((failure: unknown) => failures.push(String(failure)));
  }
  return failures;
}

/** Tells whether a child of this process has ended. */
function hasExited({ exitCode, signalCode }: ChildProcess): boolean {
  return exitCode !== null || signalCode !== null;
}

/** Names a child of this process by its command line. */
export function commandLineOf({ spawnargs }: ChildProcess): string {
  return `\`${spawnargs.join(" ")}\``;
}

/** Tells whether a process has an id. */
function runs(pid: number): boolean {
  try {
    return process.kill(pid, 0);
  } catch {
    return false;
  }
}
