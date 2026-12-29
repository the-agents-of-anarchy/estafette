const START_ANEW =
  "`/reload` starts a new server, which takes back the name this session had, unless you registered the server yourself without `--name`: then the agent has to join again. `/mcp` shows why the last one ended.";
const HOW_TO_BE_SEEN =
  "estafette finds its server by the system's list of processes and by its runtime directory: let pi read both, which a sandbox may refuse it, and messages are shown without a reload.";

/** Whether the messages of this pi's servers reach the session. */
export type Reach =
  | { readonly kind: "shown"; readonly pid: number }
  | { readonly kind: "no server" }
  | { readonly kind: "unseen"; readonly cause: string }
  | { readonly kind: "not connected"; readonly pid: number; readonly cause: string };

/** Tells whether a server is known to run, though its messages may not be shown. */
export function isServerRunning({ kind }: Reach): boolean {
  return kind === "shown" || kind === "not connected";
}

/** Says what keeps the messages of the servers from being shown and what to do, or nothing. */
export function faultOfReach(reach: Reach): string | undefined {
  if (reach.kind === "shown") return undefined;
  const fault = reach.kind === "unseen" ? `it cannot be seen whether the estafette server runs (${reach.cause})` : `the estafette server ${serverInWords(reach)}`;
  return `No message from other agents can be shown: ${fault}. ${adviceFor(reach)}`;
}

/** Says what a person can do for the messages of the servers to be shown. */
export function adviceFor(reach: Reach): string {
  return reach.kind === "unseen" ? HOW_TO_BE_SEEN : START_ANEW;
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
      return `runs as process ${reach.pid}`;
  }
}
