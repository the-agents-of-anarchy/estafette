import { accessSync, constants, statSync } from "node:fs";
import { dirname, join } from "node:path";

import type { Machine } from "./machine.ts";
import { handedInvitation } from "./member.ts";
import { handedKey, KEY_VARIABLE, runWithoutKey } from "./run-without-key.ts";

const PROGRAM_NAME = "estafette";
const KEEPER_NAME = "estafette-keeper";
const KEEPER_OPTION_IN_HELP = "--keeper <";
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

/** What a person is told when the program takes no keeper. */
const OLDER_THAN_THE_EXTENSION = `estafette is installed but older than this extension, which is made for a newer one; ${HOW_TO_INSTALL}`;

/** The keeper a session's server is started with, or none where the session can start without one and none stands there; or what keeps the extension from starting a server, as the person is told it. */
export type KeeperOrFault = { readonly keeper: string | undefined } | { readonly fault: string };

/** Finds the program in `~/.local/bin`, where the installer puts it, or else in `PATH`. */
export function findProgram({ HOME, PATH }: Machine["environment"]): string | undefined {
  const directories = [HOME ? join(HOME, INSTALLED_UNDER_HOME) : "", ...(PATH ?? "").split(":")];
  return directories
    .filter((directory) => directory !== "")
    .map((directory) => join(directory, PROGRAM_NAME))
    .find(isProgram);
}

/** Gives the keeper to start the program with as a session's server, or what forbids that start. A program older than this extension is not started, whatever the session was handed; only of another is it asked whether a keeper stands beside it. */
export async function keeperOrFault(program: string, environment: Machine["environment"], patience: AbortSignal): Promise<KeeperOrFault> {
  const faultOfItsAge = faultOfAge(await helpOfMcp(program, environment, patience), handedKey(environment) !== undefined);
  if (faultOfItsAge !== undefined) return { fault: faultOfItsAge };
  const keeper = keeperBeside(program);
  if (isProgram(keeper)) return { keeper };
  return isHandedKeyAndNetwork(environment) ? { keeper: undefined } : { fault: noKeeperAt(keeper) };
}

/** Tells whether an environment hands over all that a session cannot start without; blanks alone hand over nothing. */
function isHandedKeyAndNetwork(environment: Machine["environment"]): boolean {
  return handedKey(environment) !== undefined && handedInvitation(environment) !== undefined;
}

/** Says by the program's help of `mcp` that it is older than this extension, or nothing where it is not. A help that fails forbids nothing but the handing of a key, which goes to no program that is not known to take one. */
function faultOfAge(help: string | undefined, isHandedAKey: boolean): string | undefined {
  if (help === undefined) return isHandedAKey ? UNKNOWN_TO_TAKE_A_KEY : undefined;
  if (isHandedAKey && !help.includes(KEY_VARIABLE)) return OLDER_THAN_HANDED_KEYS;
  return help.includes(KEEPER_OPTION_IN_HELP) ? undefined : OLDER_THAN_THE_EXTENSION;
}

/** Gives the program's help of `mcp`, or nothing where it fails, prints none or does not end in time. */
function helpOfMcp(program: string, environment: Machine["environment"], patience: AbortSignal): Promise<string | undefined> {
  return runWithoutKey(program, ["help", "mcp"], environment, patience).catch(() => undefined);
}

/** Gives the mark that the program shows of the network of the invitation at hand, or nothing where there is no invitation, or where the program fails, as an older one does, or does not end in time. */
export async function markOfTheNetworkAtHand(program: string, environment: Machine["environment"], patience: AbortSignal): Promise<string | undefined> {
  if (handedInvitation(environment) === undefined) return undefined;
  return runWithoutKey(program, ["show-network-mark"], environment, patience).then((printed) => printed.trim(), () => undefined);
}

/** Gives where the installer puts the keeper, which is beside the program. */
export function keeperBeside(program: string): string {
  return join(dirname(program), KEEPER_NAME);
}

/** What a person is told when no keeper that this user may run stands at a path beside the program. */
function noKeeperAt(keeper: string): string {
  return `no estafette-keeper can be run at ${keeper}, beside estafette; ${HOW_TO_INSTALL}`;
}

/** Tells whether a path leads to a file this user may run. */
export function isProgram(path: string): boolean {
  try {
    accessSync(path, constants.X_OK);
    return statSync(path).isFile();
  } catch {
    return false;
  }
}
