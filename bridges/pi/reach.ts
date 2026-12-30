import type { Fault } from "./alarm.ts";

const START_ANEW =
  "`/reload` starts a new server, which takes back the name this session had, unless you registered the server yourself without `--name`: then the agent has to join again. A server that was registered by hand with a network's name no longer starts; `pi mcp remove estafette`, then `/reload`.";
const HOW_TO_BE_SEEN =
  "estafette finds its server by the system's list of processes and by its runtime directory: let pi read both, which a sandbox may refuse it, and messages are shown without a reload.";

/** Whether the messages of this session's servers reach it, and why none can come where a server is in no network, in the server's own words, with whether it was in one or was started to join one. */
export type Reach =
  | { readonly kind: "shown"; readonly pid: number }
  | { readonly kind: "joining"; readonly pid: number; readonly name: string }
  | { readonly kind: "not joined"; readonly pid: number; readonly refusal: string; readonly hadAName: boolean }
  | { readonly kind: "no server" }
  | { readonly kind: "unseen"; readonly cause: string }
  | { readonly kind: "not connected"; readonly pid: number; readonly cause: string };

/** How one server that runs is reached. */
export type ReachOfAServer = Extract<Reach, { readonly pid: number }>;

/** How the session's own server is reached, each one that the person registered, and each that did not say whose it is. */
export interface Reaches {
  readonly own: Reach;
  readonly others: readonly ReachOfAServer[];
  readonly unknown: readonly ReachOfAServer[];
}

/** Tells whether a server is known to run, though its messages may not be shown. */
export function isServerRunning(reach: Reach): boolean {
  return "pid" in reach;
}

/** Tells what a person is to hear unasked of what keeps messages from the session, or nothing, as where a session has not joined yet. */
export function faultOfReach(reach: Reach): Fault | undefined {
  const words = wordsForWhoDidNotAsk(reach);
  return words === undefined ? undefined : { kind: reach.kind, words };
}

/** Says what keeps messages from the session and what to do, or nothing where that is no fault. */
function wordsForWhoDidNotAsk(reach: Reach): string | undefined {
  switch (reach.kind) {
    case "shown":
    case "joining":
      return undefined;
    case "not joined":
      return reach.hadAName ? `No message from other agents can come: ${outOfAnyNetwork(reach.refusal)}` : undefined;
    case "unseen":
      return `No message from other agents can be shown: it cannot be seen whether the estafette server runs (${reach.cause}). ${HOW_TO_BE_SEEN}`;
    case "no server":
    case "not connected":
      return `No message from other agents can be shown: the estafette server ${serverInWords(reach)}. ${START_ANEW}`;
  }
}

/** Says how the messages of the servers fare, as what follows their name, and what a person can do where they are not shown. */
export function messagesInWords(reach: Reach): string {
  switch (reach.kind) {
    case "shown":
      return "shown as they arrive";
    case "joining":
      return `none can come yet: this session is still joining as \`${reach.name}\``;
    case "not joined":
      return `none can come: ${outOfAnyNetwork(reach.refusal)}`;
    case "unseen":
      return `not shown. ${HOW_TO_BE_SEEN}`;
    case "no server":
    case "not connected":
      return `not shown. ${START_ANEW}`;
  }
}

/** Says how the server is, as what follows its name. */
export function serverInWords(reach: Reach): string {
  switch (reach.kind) {
    case "unseen":
      return `it cannot be seen whether it runs (${reach.cause})`;
    case "no server":
      return "does not run";
    case "not connected":
      return `runs as process ${reach.pid}, but its inbox gives no connection (${reach.cause})`;
    case "shown":
    case "joining":
    case "not joined":
      return `runs as process ${reach.pid}`;
  }
}

/** Says how a server beside the session's own is and how its messages fare, as what follows its name. */
export function otherServerInWords(reach: ReachOfAServer): string {
  const server = serverInWords(reach);
  switch (reach.kind) {
    case "shown":
      return `${server}; its messages are shown as they arrive`;
    case "joining":
      return `${server} and is still joining as \`${reach.name}\``;
    case "not joined":
      return `${server} and is in no network: ${reach.refusal}`;
    case "not connected":
      return server;
  }
}

/** Says that the session is in no network, with the server's own sentence on why and what to do. */
function outOfAnyNetwork(refusal: string): string {
  return `this session is in no network. ${refusal}`;
}
