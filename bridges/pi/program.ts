import { accessSync, constants, statSync } from "node:fs";
import { join } from "node:path";

import type { Machine } from "./machine.ts";
import { KEY_VARIABLE, runWithoutKey } from "./run-without-key.ts";

const PROGRAM_NAME = "estafette";
const INSTALLED_UNDER_HOME = ".local/bin";

/** How a person installs the program, as a sentence that follows what says it is missing. */
export const HOW_TO_INSTALL =
  "the line that installs it is `curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh`, and `/reload` must follow it.";

/** What keeps messages from being shown when the program is missing, in the words of Claude Code's plugin. */
export const NOT_INSTALLED = `estafette is not installed; ${HOW_TO_INSTALL}`;

/** What a person is told of a program that knows of no key in the environment. */
const OLDER_THAN_HANDED_KEYS = `estafette is installed but older than handed keys: it would pass over the key in \`${KEY_VARIABLE}\` and make this session another member, so this extension did not start it. A newer one is needed; ${HOW_TO_INSTALL}`;

/** What a person is told of a program of which it cannot be known whether it takes a key in the environment. */
const UNKNOWN_TO_TAKE_A_KEY = `estafette gave no answer to \`estafette help mcp\`: it may be older than handed keys, pass over the key in \`${KEY_VARIABLE}\` and make this session another member, so this extension did not start it. \`/reload\` asks it again; where that does not help, ${HOW_TO_INSTALL}`;

/** Finds the program in `~/.local/bin`, where the installer puts it, or else in `PATH`. */
export function findProgram({ HOME, PATH }: Machine["environment"]): string | undefined {
  const directories = [HOME ? join(HOME, INSTALLED_UNDER_HOME) : "", ...(PATH ?? "").split(":")];
  return directories
    .filter((directory) => directory !== "")
    .map((directory) => join(directory, PROGRAM_NAME))
    .find(isProgram);
}

/** Says what keeps the program from being handed the member's key, or nothing where its help of `mcp` names the variable that holds it. */
export async function faultBesideAHandedKey(program: string, environment: Machine["environment"], patience: AbortSignal): Promise<string | undefined> {
  const help = await helpOfMcp(program, environment, patience);
  if (help === undefined) return UNKNOWN_TO_TAKE_A_KEY;
  return help.includes(KEY_VARIABLE) ? undefined : OLDER_THAN_HANDED_KEYS;
}

/** Gives the program's help of `mcp`, or nothing where it fails or does not end in time. */
function helpOfMcp(program: string, environment: Machine["environment"], patience: AbortSignal): Promise<string | undefined> {
  return runWithoutKey(program, ["help", "mcp"], environment, patience).catch(() => undefined);
}

/** Tells whether a path leads to a file this user may run. */
function isProgram(path: string): boolean {
  try {
    accessSync(path, constants.X_OK);
    return statSync(path).isFile();
  } catch {
    return false;
  }
}
