import { LIMITS_IN_WORDS } from "./limits.ts";
import { HOW_TO_INSTALL } from "./program.ts";
import { adviceFor, isServerRunning, type Reach, serverInWords } from "./reach.ts";

const NO_ANSWER_BEGAN = ". No answer began to the last: send any prompt and the model reads it.";
const PERSONS_SERVER_HAS_THE_KEY =
  "A server that you registered yourself runs here and has the key too: where its program is older than handed keys, it can make this session another member. Have its command start a newer one, or take it out by `pi mcp remove` and the name you gave it; `/reload` must follow.";

/** What the doctor finds in a session whose program was found, which gives no version where it no longer runs. */
export interface Findings {
  /** Why the extension starts no server beside a handed key, where it starts none. */
  readonly fault: string | undefined;
  readonly program: string;
  readonly version: string | undefined;
  readonly reach: Reach;
  /** Whether pi is idle though the model gave no answer since the last message. */
  readonly isUnanswered: boolean;
  readonly leftOut: { readonly byLimits: number; readonly unreadable: number };
}

/** Words the doctor's findings, a line each, and tells whether all is well. */
export function report({ fault, program, version, reach, isUnanswered, leftOut }: Findings): { text: string; allIsWell: boolean } {
  const unreadable = leftOut.unreadable === 0 ? "" : `${leftOut.unreadable} that this version cannot read; `;
  const lines = [
    ...(fault === undefined ? [] : [fault, ...(isServerRunning(reach) ? [PERSONS_SERVER_HAS_THE_KEY] : [])]),
    version === undefined ? `program: does not run, at ${program}; ${HOW_TO_INSTALL}` : `program: ${version}, at ${program}`,
    `server: ${serverInWords(reach)}`,
    reach.kind === "shown" ? `messages: shown as they arrive${isUnanswered ? NO_ANSWER_BEGAN : ""}` : `messages: not shown. ${adviceFor(reach)}`,
    `left out: ${unreadable}${leftOut.byLimits} by the limits (${LIMITS_IN_WORDS})`,
  ];
  return { text: lines.join("\n"), allIsWell: fault === undefined && version !== undefined && reach.kind === "shown" };
}
