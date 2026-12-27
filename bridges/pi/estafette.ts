import { setTimeout as pause } from "node:timers/promises";

import { type ExtensionAPI, VERSION } from "@earendil-works/pi-coding-agent";

import { estafetteInPi } from "./extension.ts";
import type { LeftMembers } from "./kept-member.ts";

const LEFT_MEMBERS = Symbol.for("estafette: members left by sessions");

/** Hands the extension the machine pi runs on. */
export default function (pi: ExtensionAPI): void {
  estafetteInPi(pi, {
    piVersion: VERSION,
    pid: process.pid,
    uid: process.getuid?.(),
    environment: process.env,
    processTree: process.platform === "linux" ? "/proc" : undefined,
    leftMembers: leftMembersOfThisProcess(),
    now: () => performance.now(),
    pause: (milliseconds) => pause(milliseconds),
    giveUpAfter: (milliseconds) => AbortSignal.timeout(milliseconds),
    every: repeatEvery,
  });
}

/** Gives the one place of this process for left members, whichever load of the extension asks. */
function leftMembersOfThisProcess(): LeftMembers {
  const shared = globalThis as { [LEFT_MEMBERS]?: LeftMembers };
  return (shared[LEFT_MEMBERS] ??= new Map());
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
