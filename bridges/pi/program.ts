import { accessSync, constants, statSync } from "node:fs";
import { join } from "node:path";

import type { Machine } from "./machine.ts";

const PROGRAM_NAME = "estafette";
const INSTALLED_UNDER_HOME = ".local/bin";

/** How a person installs the program, as a sentence that follows what says it is missing. */
export const HOW_TO_INSTALL =
  "the line that installs it is `curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh`, and `/reload` must follow it.";

/** What keeps messages from being shown when the program is missing, in the words of Claude Code's plugin. */
export const NOT_INSTALLED = `estafette is not installed; ${HOW_TO_INSTALL}`;

/** Finds the program in `~/.local/bin`, where the installer puts it, or else in `PATH`. */
export function findProgram({ HOME, PATH }: Machine["environment"]): string | undefined {
  const directories = [HOME ? join(HOME, INSTALLED_UNDER_HOME) : "", ...(PATH ?? "").split(":")];
  return directories
    .filter((directory) => directory !== "")
    .map((directory) => join(directory, PROGRAM_NAME))
    .find(isProgram);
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
