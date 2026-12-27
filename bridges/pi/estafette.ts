import { setTimeout as pause } from "node:timers/promises";

import { type ExtensionAPI, VERSION } from "@earendil-works/pi-coding-agent";

import type { LeftMessage } from "./delivery.ts";
import { estafetteInPi } from "./extension.ts";

const CARRIED_BETWEEN_SESSIONS = Symbol.for("estafette.carried-between-sessions");
const wholeProcess = globalThis as { [CARRIED_BETWEEN_SESSIONS]?: LeftMessage[] };

/** Hands the extension the machine pi runs on. */
export default function (pi: ExtensionAPI): void {
  estafetteInPi(pi, {
    piVersion: VERSION,
    environment: process.env,
    processTree: process.platform === "linux" ? "/proc" : undefined,
    now: () => performance.now(),
    pause: (milliseconds) => pause(milliseconds),
    carried: (wholeProcess[CARRIED_BETWEEN_SESSIONS] ??= []),
    sayAfterPi: (text) => process.stderr.write(`${text}\n`),
    giveUpAfter: (milliseconds) => AbortSignal.timeout(milliseconds),
    every: repeatEvery,
  });
}

/** Repeats an act at once and then after each pause, the pause beginning when the act is over. */
function repeatEvery(milliseconds: number, act: () => Promise<void>): () => void {
  let timer: NodeJS.Timeout | undefined;
  let stopped = false;
  const repeat = async () => {
    await act();
    if (!stopped) timer = setTimeout(repeat, milliseconds);
  };
  void repeat();
  return () => {
    stopped = true;
    clearTimeout(timer);
  };
}
