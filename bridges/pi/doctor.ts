import { LIMITS_IN_WORDS } from "./limits.ts";
import { HOW_TO_INSTALL } from "./program.ts";
import type { Reach } from "./watch.ts";

const START_ANEW =
  "`/reload` starts a new server, which takes back the name this session had, unless you registered the server yourself without `--name`: then the agent has to join again. `/mcp` shows why the last one ended.";
const NO_ANSWER_BEGAN = ". No answer began to the last: send any prompt and the model reads it.";
const HOW_TO_BE_SEEN =
  "estafette finds its server by the system's list of processes and by its runtime directory: let pi read both, which a sandbox may refuse it, and messages are shown without a reload.";

/** Says what keeps the messages of the servers from being shown and what to do, or nothing. */
export function faultOfReach(reach: Reach): string | undefined {
  if (reach.kind === "shown") return undefined;
  const fault = reach.kind === "unseen" ? `it cannot be seen whether the estafette server runs (${reach.cause})` : `the estafette server ${stateOfServer(reach)}`;
  return `No message from other agents can be shown: ${fault}. ${adviceFor(reach)}`;
}

/** Says what a person can do for the messages of the servers to be shown. */
function adviceFor(reach: Reach): string {
  return reach.kind === "unseen" ? HOW_TO_BE_SEEN : START_ANEW;
}

/** Says how the server is, as what follows its name. */
function stateOfServer(reach: Reach): string {
  switch (reach.kind) {
    case "unseen":
      return `it cannot be seen whether it runs (${reach.cause})`;
    case "no server":
      return "does not run";
    case "not connected":
      return `runs as process ${reach.pid}, but its inbox gives no connection (${reach.cause})`;
    case "shown":
      return `runs as process ${reach.pid}`;
  }
}

/** What the doctor finds in a session whose program was found, which gives no version where it no longer runs. */
export interface Findings {
  readonly program: string;
  readonly version: string | undefined;
  readonly reach: Reach;
  /** Whether pi is idle though the model gave no answer since the last message. */
  readonly isUnanswered: boolean;
  readonly leftOut: { readonly byLimits: number; readonly unreadable: number };
}

/** Words the doctor's findings, a line each, and tells whether all is well. */
export function report({ program, version, reach, isUnanswered, leftOut }: Findings): { text: string; allIsWell: boolean } {
  const unreadable = leftOut.unreadable === 0 ? "" : `${leftOut.unreadable} that this version cannot read; `;
  const lines = [
    version === undefined ? `program: does not run, at ${program}; ${HOW_TO_INSTALL}` : `program: ${version}, at ${program}`,
    `server: ${stateOfServer(reach)}`,
    reach.kind === "shown" ? `messages: shown as they arrive${isUnanswered ? NO_ANSWER_BEGAN : ""}` : `messages: not shown. ${adviceFor(reach)}`,
    `left out: ${unreadable}${leftOut.byLimits} by the limits (${LIMITS_IN_WORDS})`,
  ];
  return { text: lines.join("\n"), allIsWell: version !== undefined && reach.kind === "shown" };
}
