import { basename } from "node:path";

import { LIMITS_IN_WORDS } from "./limits.ts";
import type { Machine } from "./machine.ts";
import type { NetworkVariables } from "./member.ts";
import { HOW_TO_INSTALL } from "./program.ts";
import { isServerRunning, messagesInWords, otherServerInWords, type Reaches, serverInWords } from "./reach.ts";
import { runWithoutKey } from "./run-without-key.ts";

const DOCTOR_ARGUMENT = "doctor";
const NO_ANSWER_BEGAN = ". No answer began to the last: send any prompt and the model reads it.";
const PERSONS_SERVER_HAS_THE_KEY =
  "A server that you registered yourself runs here and has the key too: where its program is older than handed keys, it can make this session another member. Have its command start a newer one, or take it out by `pi mcp remove` and the name you gave it; `/reload` must follow.";

/** What a doctor says for a person to read, and whether all is well. */
export interface Report {
  readonly text: string;
  readonly allIsWell: boolean;
}

/** Why the extension starts no server, and whether pi was handed a key, which a server of the person's then has too. */
interface NoStart {
  readonly fault: string;
  readonly isHandedAKey: boolean;
}

/** What the doctor finds in a session whose program was found, which gives no version where it no longer runs. */
export interface Findings {
  /** What keeps the extension from starting a server, if anything does. */
  readonly noStart: NoStart | undefined;
  readonly program: string;
  readonly version: string | undefined;
  readonly reaches: Reaches;
  /** Whether pi is idle though the model gave no answer since the last message. */
  readonly isUnanswered: boolean;
  readonly leftOut: { readonly byLimits: number; readonly unreadable: number };
}

/** Words the command that ran the keeper's doctor as a person types it, with the variables that were handed to it. */
function commandOfTheKeepersDoctor(keeper: string, handed: NetworkVariables): string {
  return [...Object.entries(handed).map(([variable, value]) => `${variable}=${value}`), basename(keeper), DOCTOR_ARGUMENT].join(" ");
}

/** Runs the keeper's doctor with the variables handed to it beside the person's, and gives what it printed, where it failed what it said of that too, and a word where it said nothing or did not end. */
export async function askKeepersDoctor(keeper: string, environment: Machine["environment"], handed: NetworkVariables, patience: AbortSignal): Promise<Report> {
  try {
    return { text: (await runWithoutKey(keeper, [DOCTOR_ARGUMENT], { ...environment, ...handed }, patience)).trimEnd(), allIsWell: true };
  } catch (failure) {
    const { stdout = "", stderr = "" } = failure as { readonly stdout?: string; readonly stderr?: string };
    const told = `${stdout}${stderr}`.trimEnd();
    const ending = patience.aborted ? "did not end in time" : told === "" ? "told nothing" : undefined;
    const word = ending === undefined ? "" : `keeper: \`${commandOfTheKeepersDoctor(keeper, handed)}\` ${ending}, at ${keeper}`;
    return { text: [told, word].filter((part) => part !== "").join("\n"), allIsWell: false };
  }
}

/** Gives what is told once the keeper's doctor has told its lines: these alone, or behind the extension's own where all is well, since pi's terminal puts an information in the place of the one right before it. */
export function behindOwnLines(own: Report, keepers: Report): Report {
  return own.allIsWell && keepers.allIsWell ? { text: `${own.text}\n${keepers.text}`, allIsWell: true } : keepers;
}

/** Words what the extension itself finds, a line each, first what keeps it from starting a server, and tells whether all is well. */
export function report({ noStart, program, version, reaches: { own, others, unknown }, isUnanswered, leftOut }: Findings): Report {
  const isTheKeyWithThePersonsServer = noStart?.isHandedAKey === true && isServerRunning(own);
  const unreadable = leftOut.unreadable === 0 ? "" : `${leftOut.unreadable} that this version cannot read; `;
  const lines = [
    ...(noStart === undefined ? [] : [noStart.fault]),
    ...(isTheKeyWithThePersonsServer ? [PERSONS_SERVER_HAS_THE_KEY] : []),
    version === undefined ? `program: does not run, at ${program}; ${HOW_TO_INSTALL}` : `program: ${version}, at ${program}`,
    `server: ${serverInWords(own)}`,
    `messages: ${messagesInWords(own)}${own.kind === "shown" && isUnanswered ? NO_ANSWER_BEGAN : ""}`,
    ...others.map((other) => `another server, which you registered: ${otherServerInWords(other)}`),
    ...unknown.map((server) => `a server that did not say whose it is: ${otherServerInWords(server)}`),
    `left out: ${unreadable}${leftOut.byLimits} by the limits (${LIMITS_IN_WORDS})`,
  ];
  const areServersWell = own.kind === "shown" && [...others, ...unknown].every(({ kind }) => kind !== "not connected");
  return { text: lines.join("\n"), allIsWell: version !== undefined && areServersWell && noStart === undefined };
}
