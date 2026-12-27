import type { ChildProcess } from "node:child_process";
import { once } from "node:events";

/** Runs every ending in turn, whichever of them fails, and gives what each failed with. */
export async function failuresOfEvery(endings: readonly (() => unknown)[]): Promise<string[]> {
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

/** Ends a process by closing its input, and kills it and fails naming its command line where it does not exit in time. */
export async function endByClosingInput(child: ChildProcess, milliseconds: number): Promise<void> {
  if (child.exitCode !== null || child.signalCode !== null) return;
  child.stdin!.end();
  const description = `the exit of \`${child.spawnargs.join(" ")}\`, which is killed`;
  await within(milliseconds, description, once(child, "exit")).catch((failure: unknown) => {
    child.kill("SIGKILL");
    throw failure;
  });
}
