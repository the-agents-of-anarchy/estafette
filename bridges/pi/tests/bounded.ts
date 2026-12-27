import type { ChildProcess } from "node:child_process";
import { once } from "node:events";
import { constants } from "node:fs";
import { open, readFile, writeFile } from "node:fs/promises";

/** Runs every ending in turn, whichever of them fails, and gives what each failed with. */
export async function failuresOfEndings(endings: readonly (() => unknown)[]): Promise<string[]> {
  const failures: string[] = [];
  for (const ending of endings) {
    try {
      await ending();
    } catch (failure) {
      failures.push(String(failure));
    }
  }
  return failures;
}

/** Waits for what is awaited, and fails naming it where it does not come in time. */
export function within<Value>(milliseconds: number, description: string, awaited: Promise<Value>): Promise<Value> {
  const patience = AbortSignal.timeout(milliseconds);
  const givenUp = new Promise<never>((_, giveUp) => {
    patience.addEventListener("abort", () => giveUp(new Error(`not within ${milliseconds} ms: ${description}`)));
  });
  return Promise.race([awaited, givenUp]);
}

/** Asks again and again until there is an answer, and fails naming what was asked for. */
export async function until<Answer>(milliseconds: number, description: string, ask: () => Promise<Answer | undefined>): Promise<Answer> {
  const patience = AbortSignal.timeout(milliseconds);
  for (;;) {
    const answer = await ask();
    if (answer !== undefined) return answer;
    if (patience.aborted) throw new Error(`not within ${milliseconds} ms: ${description}`);
  }
}

/** Reads all that a named pipe gives, and fails naming the wait where nothing writes into it in time. */
export function readFromPipe(milliseconds: number, description: string, pipe: string): Promise<string> {
  const read = readFile(pipe, "utf8");
  return within(milliseconds, description, read).catch(async (failure: unknown) => {
    const writer = await open(pipe, constants.O_WRONLY | constants.O_NONBLOCK);
    await writer.close();
    throw failure;
  });
}

/** Writes into a named pipe, and fails naming the wait where nothing reads it in time. */
export async function writeIntoPipe(milliseconds: number, description: string, pipe: string, text: string): Promise<void> {
  const written = writeFile(pipe, text);
  await within(milliseconds, description, written).catch(async (failure: unknown) => {
    const reader = await open(pipe, constants.O_RDONLY | constants.O_NONBLOCK);
    await reader.close();
    await written.catch(() => undefined);
    throw failure;
  });
}

/** Ends a process by closing its input, and kills it and fails naming its command line where it does not exit in time. */
export async function endProcess(child: ChildProcess, milliseconds: number): Promise<void> {
  if (child.exitCode !== null || child.signalCode !== null) return;
  child.stdin!.end();
  const description = `the exit of \`${child.spawnargs.join(" ")}\`, which is killed`;
  await within(milliseconds, description, once(child, "exit")).catch((failure: unknown) => {
    child.kill("SIGKILL");
    throw failure;
  });
}
