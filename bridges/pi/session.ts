import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";

import { Alarm } from "./alarm.ts";
import { Delivery } from "./delivery.ts";
import { type Findings, report } from "./doctor.ts";
import type { Frame } from "./inbox.ts";
import { Limits, LIMITS_IN_WORDS } from "./limits.ts";
import type { Machine } from "./machine.ts";
import { peerMessage } from "./message.ts";
import { faultOfReach } from "./reach.ts";
import { isSendToolOfAnotherServer, SEND_TOOL } from "./tools.ts";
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
  readonly #pi: Pick<ExtensionAPI, "getActiveTools" | "getAllTools">;
  readonly #context: ExtensionContext;
  readonly #machine: Machine;
  readonly #limits = new Limits();
  readonly #leftOut = { byLimits: 0, unreadable: 0 };
  readonly #closing = new AbortController();
  readonly #watch: ServerWatch;
  #isAServerDue: boolean;

  constructor(
    pi: Pick<ExtensionAPI, "sendMessage" | "appendEntry" | "getActiveTools" | "getAllTools">,
    context: ExtensionContext,
    machine: Machine,
    registersAServer: boolean,
  ) {
    this.#isAServerDue = registersAServer;
    this.#pi = pi;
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
      const reach = this.#watch.reach();
      this.#isAServerDue ||= reach.kind === "shown" || reach.kind === "not connected";
      alarm.hear(this.#isAServerDue ? faultOfReach(reach) : undefined, machine.now());
    });
    this.#closing.signal.addEventListener("abort", stopDelivering);
    this.#closing.signal.addEventListener("abort", stopLooking);
  }

  /** Whether a server that is not there is a fault: one is to run, or one was followed. */
  get isAServerDue(): boolean {
    return this.#isAServerDue;
  }

  /** Reports how the messages fare, with the program that was found, its version and why it is not started, if it is not. */
  report({ fault, program, version }: Pick<Findings, "fault" | "program" | "version">): void {
    const isUnanswered = this.#context.isIdle() && this.delivery.isLastOnTheBranchUnanswered;
    const { text, allIsWell } = report({ fault, program, version, reach: this.#watch.reach(), isUnanswered, leftOut: this.#leftOut });
    this.#context.ui.notify(text, allIsWell ? "info" : "warning");
  }

  /** Lets go of every server and stops looking. */
  close(): void {
    this.#closing.abort();
  }

  /** Takes a frame of a server, to be shown if the limits admit it. */
  #take(frame: Frame): void {
    if (this.#limits.admit(frame.from, frame.body, this.#machine.now())) this.delivery.arrive(peerMessage(frame, this.#answeringTool()));
    else this.#leaveOut("byLimits", leftOutByLimits(frame.from));
  }

  /** Gives the name of the tool that answers a message, or nothing where the message may have come from a server under another name. */
  #answeringTool(): string | undefined {
    const isKnown = this.#watch.followsOneServer && this.#isDeclaredAsTheOnlySendTool();
    return isKnown ? SEND_TOOL : undefined;
  }

  /** Tells whether pi declares the extension's send tool to the model and has no send tool of another MCP server. */
  #isDeclaredAsTheOnlySendTool(): boolean {
    return this.#pi.getActiveTools().includes(SEND_TOOL) && !this.#pi.getAllTools().some(({ name }) => isSendToolOfAnotherServer(name));
  }

  /** Counts a message that is not shown, telling the first of its kind. */
  #leaveOut(kind: "byLimits" | "unreadable", notice: string): void {
    this.#leftOut[kind] += 1;
    if (this.#leftOut[kind] === 1) this.#context.ui.notify(notice, "warning");
  }
}
