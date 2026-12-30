import { execFile } from "node:child_process";
import { basename } from "node:path";
import { promisify } from "node:util";

import type { Machine } from "./machine.ts";

/** The variable by which a member's key is handed to pi. */
export const KEY_VARIABLE = "ESTAFETTE_KEY";

/** Gives the member's key that an environment hands over, without blanks, or nothing where the variable is unset or holds blanks alone. */
export function handedKey({ [KEY_VARIABLE]: text = "" }: Machine["environment"]): string | undefined {
  return text.replace(/\s/g, "") || undefined;
}

/** Runs a program for no longer than the patience lasts, with pi's environment less the member's key, which is for the server alone, and gives what it printed on standard output, failing where it told nothing there though it ended well. */
export async function runWithoutKey(
  program: string,
  args: readonly string[],
  { [KEY_VARIABLE]: _, ...environment }: Machine["environment"],
  patience: AbortSignal,
): Promise<string> {
  const running = promisify(execFile)(program, args, { env: environment, signal: patience, killSignal: "SIGKILL" });
  running.child.stdin?.end();
  patience.addEventListener("abort", () => {
    running.child.stdout?.destroy();
    running.child.stderr?.destroy();
  });
  const { stdout, stderr } = await running;
  if (stdout.trim() === "") throw Object.assign(new Error(`\`${basename(program)}\` told nothing`), { stdout, stderr });
  return stdout;
}
