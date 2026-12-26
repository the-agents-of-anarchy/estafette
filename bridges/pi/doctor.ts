import { LIMITS_IN_WORDS } from "./limits.ts";
import type { Reach } from "./watch.ts";

const INSTALLING_LINE =
  "curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh";
const LOWEST_PI = { major: 1, minor: 2 };
const START_ANEW = "`/mcp reconnect estafette` starts a new one, which the agent then has to join again; `/mcp` shows why the last one ended";

/** What keeps messages from being shown when the program is missing, in the words of Claude Code's plugin. */
export const NOT_INSTALLED = `estafette is not installed; the line that installs it is \`${INSTALLING_LINE}\`, and \`/reload\` must follow it.`;

/** Says what is wrong with a pi below the lowest one served, or nothing. */
export function faultOfPi(version: string): string | undefined {
  const [major = 0, minor = 0] = version.split(".").map(Number);
  if (major > LOWEST_PI.major || (major === LOWEST_PI.major && minor >= LOWEST_PI.minor)) return undefined;
  return `estafette needs pi ${LOWEST_PI.major}.${LOWEST_PI.minor}.0 or newer, and this is ${version}: here a message that wakes the session would bring the model a turn without its system prompt. \`pi update\` updates pi; start it again afterwards.`;
}

/** Says what keeps the messages of the servers from being shown, or nothing. */
export function faultOfReach(reach: Reach): string | undefined {
  switch (reach.kind) {
    case "shown":
      return undefined;
    case "no server":
      return `No message from other agents can be shown: pi runs no estafette server. ${START_ANEW}.`;
    case "not connected":
      return `No message from other agents can be shown: the inbox of estafette's server ${reach.pid} gives no connection (${reach.cause}). ${START_ANEW}.`;
  }
}

/** What a person is told when the limits leave out a message. */
export function leftOutByLimits(from: string): string {
  return `estafette left out a message from ${from}: ${LIMITS_IN_WORDS}. The agent still finds it in its inbox, and /estafette counts what is left out.`;
}

/** What a person is told when a server sends what is no message to this version. */
export const leftOutUnreadable =
  "estafette left out a message that cannot be read by this version of the extension. `pi update --extensions` updates it, and /estafette counts what is left out.";

/** Words the whole report of a session whose program was found. */
export function report(found: {
  program: string;
  version: string;
  reach: Reach;
  leftOut: { byLimits: number; unreadable: number };
}): string {
  const { program, version, reach, leftOut } = found;
  const fault = faultOfReach(reach);
  const unreadable = leftOut.unreadable === 0 ? "" : `${leftOut.unreadable} that this version cannot read; `;
  return [
    `program: ${version}, at ${program}`,
    reach.kind === "no server" ? "server: none runs" : `server: runs as process ${reach.pid}`,
    fault === undefined ? "messages: shown as they arrive" : `messages: not shown. ${fault}`,
    `left out: ${unreadable}${leftOut.byLimits} by the limits (${LIMITS_IN_WORDS})`,
  ].join("\n");
}
