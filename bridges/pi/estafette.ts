import { randomUUID } from "node:crypto";
import { statSync } from "node:fs";
import { setTimeout as pause } from "node:timers/promises";

import { type ExtensionAPI, VERSION } from "@earendil-works/pi-coding-agent";

import { estafetteInPi } from "./extension.ts";
import type { LeftBySessions } from "./kept-member.ts";

const LEFT_BY_SESSIONS = Symbol.for("estafette: members left by sessions");

/** Hands the extension the machine pi runs on. */
export default function (pi: ExtensionAPI): Promise<void> {
  return estafetteInPi(pi, {
    piVersion: VERSION,
    pid: process.pid,
    uid: process.getuid?.(),
    environment: process.env,
    processTree: process.platform === "linux" ? "/proc" : undefined,
    leftBySessions: leftBySessionsOfThisProcess(),
    newSessionMark: () => randomUUID(),
    now: () => performance.now(),
    pause: (milliseconds) => pause(milliseconds),
    isFile,
    giveUpAfter: (milliseconds) => AbortSignal.timeout(milliseconds),
    every: repeatEvery,
  });
}

/** Tells whether a file stands at a path, through links, and no where the system refuses to say. */
function isFile(path: string): boolean {
  try {
    return statSync(path).isFile();
  } catch {
    return false;
  }
}

/** Gives the one place of this process for what sessions have left, whichever load of the extension asks. */
function leftBySessionsOfThisProcess(): LeftBySessions {
  const shared = globalThis as { [LEFT_BY_SESSIONS]?: LeftBySessions };
  return (shared[LEFT_BY_SESSIONS] ??= new Map());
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
