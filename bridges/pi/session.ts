import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";

import { Alarm } from "./alarm.ts";
import { Delivery } from "./delivery.ts";
import { type Findings, faultOfReach, report } from "./doctor.ts";
import type { Frame } from "./inbox.ts";
import { Limits, LIMITS_IN_WORDS } from "./limits.ts";
import type { Machine } from "./machine.ts";
import { peerMessage } from "./message.ts";
import { ServerWatch } from "./watch.ts";

const LOOK_EVERY_MS = 2_000;

/** What a person is told when the limits leave out a message. */
function leftOutByLimits(from: string): string {
  return `estafette left out a message from ${from}: ${LIMITS_IN_WORDS}. The agent still finds it in its inbox, and /estafette counts what is left out.`;
}

/** What a person is told when a server sends what is no message to this version. */
const leftOutUnreadable =
  "estafette left out a message that cannot be read by this version of the extension. `pi update --extensions` updates it, and /estafette counts what is left out.";

/** One pi session while it is open: the servers watched for it, and what became of their messages. */
export class Session {
  readonly delivery: Delivery;
  readonly #context: ExtensionContext;
  readonly #machine: Machine;
  readonly #limits = new Limits();
  readonly #leftOut = { byLimits: 0, unreadable: 0 };
  readonly #closing = new AbortController();
  readonly #watch: ServerWatch;

  constructor(pi: Pick<ExtensionAPI, "sendMessage">, context: ExtensionContext, machine: Machine) {
    this.#context = context;
    this.#machine = machine;
    this.delivery = new Delivery(pi, context);
    this.#watch = new ServerWatch(
      machine,
      { frame: (frame) => this.#take(frame), unreadable: () => this.#leaveOut("unreadable", leftOutUnreadable) },
      this.#closing.signal,
    );
    const alarm = new Alarm((fault) => this.#context.ui.notify(fault, "warning"));
    const stopDelivering = machine.every(LOOK_EVERY_MS, async () => this.delivery.deliver());
    const stopLooking = machine.every(LOOK_EVERY_MS, async () => {
      await this.#watch.look();
      if (this.#closing.signal.aborted) return;
      alarm.hear(faultOfReach(this.#watch.reach()), machine.now());
    });
    this.#closing.signal.addEventListener("abort", stopDelivering);
    this.#closing.signal.addEventListener("abort", stopLooking);
  }

  /** Reports how the messages fare, with the program that was found and its version. */
  report({ program, version }: Pick<Findings, "program" | "version">): void {
    const isUnanswered = this.#context.isIdle() && this.delivery.isUnanswered;
    const { text, allIsWell } = report({ program, version, reach: this.#watch.reach(), isUnanswered, leftOut: this.#leftOut });
    this.#context.ui.notify(text, allIsWell ? "info" : "warning");
  }

  /** Lets go of every server and stops looking. */
  close(): void {
    this.#closing.abort();
  }

  /** Takes a frame of a server, to be shown if the limits admit it. */
  #take(frame: Frame): void {
    if (this.#limits.admit(frame.from, frame.body, this.#machine.now())) this.delivery.arrive(peerMessage(frame));
    else this.#leaveOut("byLimits", leftOutByLimits(frame.from));
  }

  /** Counts a message that is not shown, telling the first of its kind. */
  #leaveOut(kind: "byLimits" | "unreadable", notice: string): void {
    this.#leftOut[kind] += 1;
    if (this.#leftOut[kind] === 1) this.#context.ui.notify(notice, "warning");
  }
}
