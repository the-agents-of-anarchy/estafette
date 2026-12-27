import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";

import { Alarm } from "./alarm.ts";
import { Delivery } from "./delivery.ts";
import { type Findings, faultOfReach, leftOutByLimits, leftOutUnreadable, report } from "./doctor.ts";
import type { Frame } from "./inbox.ts";
import { Limits } from "./limits.ts";
import type { Machine } from "./machine.ts";
import { peerMessage } from "./message.ts";
import { ServerWatch } from "./watch.ts";

const LOOK_EVERY_MS = 2_000;

/** One pi session while it is open: the servers watched for it, and what became of their messages. */
export class Session {
  readonly delivery: Delivery;
  readonly #ui: ExtensionContext["ui"];
  readonly #machine: Machine;
  readonly #limits = new Limits();
  readonly #leftOut = { byLimits: 0, unreadable: 0 };
  readonly #closing = new AbortController();
  readonly #watch: ServerWatch;

  constructor(pi: ExtensionAPI, context: ExtensionContext, machine: Machine) {
    this.#ui = context.ui;
    this.#machine = machine;
    this.delivery = new Delivery(pi, context);
    this.#watch = new ServerWatch(
      machine,
      { frame: (frame) => this.#take(frame), unreadable: () => this.#leaveOut("unreadable", leftOutUnreadable) },
      this.#closing.signal,
    );
    const alarm = new Alarm((fault) => this.#ui.notify(fault, "warning"));
    const stopWaking = machine.every(LOOK_EVERY_MS, async () => this.delivery.wake());
    const stopLooking = machine.every(LOOK_EVERY_MS, async () => {
      await this.#watch.look();
      if (this.#closing.signal.aborted) return;
      alarm.hear(faultOfReach(this.#watch.reach()), machine.now());
    });
    this.#closing.signal.addEventListener("abort", stopWaking);
    this.#closing.signal.addEventListener("abort", stopLooking);
  }

  /** Reports how the messages fare, with the program that was found and its version. */
  report({ program, version }: Pick<Findings, "program" | "version">): void {
    const { text, allIsWell } = report({ program, version, reach: this.#watch.reach(), leftOut: this.#leftOut });
    this.#ui.notify(text, allIsWell ? "info" : "warning");
  }

  /** Lets go of every server, stops looking and wakes no more. */
  close(): void {
    this.#closing.abort();
  }

  #take(frame: Frame): void {
    if (this.#limits.admit(frame.from, frame.body, this.#machine.now())) this.delivery.arrive(peerMessage(frame));
    else this.#leaveOut("byLimits", leftOutByLimits(frame.from));
  }

  /** Counts a message that is not shown, telling the first of its kind. */
  #leaveOut(kind: "byLimits" | "unreadable", notice: string): void {
    this.#leftOut[kind] += 1;
    if (this.#leftOut[kind] === 1) this.#ui.notify(notice, "warning");
  }
}
