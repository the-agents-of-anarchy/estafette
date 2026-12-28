import { execFile } from "node:child_process";
import { promisify } from "node:util";

import type { Machine } from "./machine.ts";

const KEY_VARIABLE = "ESTAFETTE_KEY";

/** Runs a program to its end with pi's environment less the member's key, which the server alone is to have, and gives what it printed. */
export async function runWithoutKey(
  program: string,
  args: readonly string[],
  { [KEY_VARIABLE]: _, ...environment }: Machine["environment"],
  patience?: AbortSignal,
): Promise<string> {
  const running = promisify(execFile)(program, args, { env: environment, signal: patience, killSignal: "SIGKILL" });
  running.child.stdin?.end();
  return (await running).stdout;
}
