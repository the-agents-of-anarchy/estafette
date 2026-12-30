import { LIMITS_IN_WORDS } from "./limits.ts";
import type { Machine } from "./machine.ts";
import { HOW_TO_INSTALL } from "./program.ts";
import { adviceFor, isServerRunning, type Reach, serverInWords } from "./reach.ts";
import { runWithoutKey } from "./run-without-key.ts";

const NO_ANSWER_BEGAN = ". No answer began to the last: send any prompt and the model reads it.";
const PERSONS_SERVER_HAS_THE_KEY =
  "A server that you registered yourself runs here and has the key too: where its program is older than handed keys, it can make this session another member. Have its command start a newer one, or take it out by `pi mcp remove` and the name you gave it; `/reload` must follow.";

/** What a doctor says for a person to read, and whether all is well. */
export interface Report {
  readonly text: string;
  readonly allIsWell: boolean;
}

/** What the keeper's doctor told where the extension starts the server, which is nothing where it starts it without a keeper, or why it starts none, and whether pi was handed a key, which a server of the person's then has too. */
type Start = { readonly keepersDoctor: Report | undefined } | { readonly fault: string; readonly isHandedAKey: boolean };

/** What the doctor finds in a session whose program was found, which gives no version where it no longer runs. */
export interface Findings {
  readonly start: Start;
  readonly program: string;
  readonly version: string | undefined;
  readonly reach: Reach;
  /** Whether pi is idle though the model gave no answer since the last message. */
  readonly isUnanswered: boolean;
  readonly leftOut: { readonly byLimits: number; readonly unreadable: number };
}

/** Gives what the keeper's doctor printed, where it failed what it said of that too, and a word where it said nothing or did not end. */
export async function askKeepersDoctor(keeper: string, environment: Machine["environment"], patience: AbortSignal): Promise<Report> {
  try {
    return { text: (await runWithoutKey(keeper, ["doctor"], environment, patience)).trimEnd(), allIsWell: true };
  } catch (failure) {
    const { stdout = "", stderr = "" } = failure as { readonly stdout?: string; readonly stderr?: string };
    const told = `${stdout}${stderr}`.trimEnd();
    const ending = patience.aborted ? "did not end in time" : told === "" ? "told nothing" : undefined;
    const word = ending === undefined ? "" : `keeper: \`estafette-keeper doctor\` ${ending}, at ${keeper}`;
    return { text: [told, word].filter((part) => part !== "").join("\n"), allIsWell: false };
  }
}

/** Words the doctor's findings, a line each, first what keeps the extension from starting a server and last what the keeper's doctor told, and tells whether all is well. */
export function report({ start, program, version, reach, isUnanswered, leftOut }: Findings): Report {
  const isTheKeyWithThePersonsServer = "fault" in start && start.isHandedAKey && isServerRunning(reach);
  const unreadable = leftOut.unreadable === 0 ? "" : `${leftOut.unreadable} that this version cannot read; `;
  const lines = [
    ...("fault" in start ? [start.fault] : []),
    ...(isTheKeyWithThePersonsServer ? [PERSONS_SERVER_HAS_THE_KEY] : []),
    version === undefined ? `program: does not run, at ${program}; ${HOW_TO_INSTALL}` : `program: ${version}, at ${program}`,
    `server: ${serverInWords(reach)}`,
    reach.kind === "shown" ? `messages: shown as they arrive${isUnanswered ? NO_ANSWER_BEGAN : ""}` : `messages: not shown. ${adviceFor(reach)}`,
    `left out: ${unreadable}${leftOut.byLimits} by the limits (${LIMITS_IN_WORDS})`,
    ...("keepersDoctor" in start && start.keepersDoctor !== undefined ? [start.keepersDoctor.text] : []),
  ];
  return { text: lines.join("\n"), allIsWell: version !== undefined && reach.kind === "shown" && "keepersDoctor" in start && start.keepersDoctor?.allIsWell !== false };
}
