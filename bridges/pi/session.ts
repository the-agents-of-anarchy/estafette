import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";

import { Alarm } from "./alarm.ts";
import { Delivery } from "./delivery.ts";
import { type Findings, type Report, report } from "./doctor.ts";
import type { Frame } from "./inbox.ts";
import { Limits, LIMITS_IN_WORDS } from "./limits.ts";
import type { KeptMember } from "./kept-member.ts";
import type { Machine } from "./machine.ts";
import { peerMessage } from "./message.ts";
import { faultOfReach, isServerRunning } from "./reach.ts";
import { isSendToolOfAnotherServer, SEND_TOOL } from "./tools.ts";
import { type Joined, ServerWatch, type WatchedSession } from "./watch.ts";

const LOOK_EVERY_MS = 2_000;
const LONGER_THAN_PI_LETS_A_SERVER_END_MS = 3_000;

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
  readonly #isLeavingOutTold = { byLimits: false, unreadable: false };
  readonly #ending = new AbortController();
  readonly #closing = new AbortController();
  readonly #watch: ServerWatch;
  readonly #keptMember: Pick<KeptMember, "hearJoined" | "identityOf">;
  #answeringTool = () => this.#nameOfAnsweringTool();
  #isAServerDue: boolean;

  constructor(
    pi: Pick<ExtensionAPI, "sendMessage" | "appendEntry" | "getActiveTools" | "getAllTools">,
    context: ExtensionContext,
    machine: Machine,
    keptMember: Pick<KeptMember, "hearJoined" | "identityOf" | "writeAgain">,
    watched: WatchedSession,
    registersAServer: boolean,
  ) {
    this.#isAServerDue = registersAServer;
    this.#pi = pi;
    this.#context = context;
    this.#machine = machine;
    this.#keptMember = keptMember;
    this.delivery = new Delivery(pi, context);
    this.#watch = new ServerWatch(
      machine,
      watched,
      {
        joined: (joined) => keptMember.hearJoined(joined, context.sessionManager),
        frame: (frame, to) => this.#take(frame, to),
        unreadable: () => this.#leaveOut("unreadable", leftOutUnreadable),
      },
      this.#closing.signal,
    );
    const alarm = new Alarm((words) => this.#warn(words));
    const stopDelivering = machine.every(LOOK_EVERY_MS, async () => {
      keptMember.writeAgain(context.sessionManager);
      this.delivery.deliver();
    });
    const stopLooking = machine.every(LOOK_EVERY_MS, async () => {
      await this.#watch.look();
      if (this.#ending.signal.aborted) return;
      const reach = this.#watch.reach();
      this.#isAServerDue ||= isServerRunning(reach);
      alarm.hear(this.#isAServerDue ? faultOfReach(reach) : undefined, machine.now());
    });
    this.#ending.signal.addEventListener("abort", stopDelivering);
    this.#ending.signal.addEventListener("abort", stopLooking);
  }

  /** Whether a server that is not there is a fault: one is to run, or one was followed. */
  get isAServerDue(): boolean {
    return this.#isAServerDue;
  }

  /** Whether the messages of a server are taken as they arrive. */
  get isConnected(): boolean {
    return this.#watch.isConnected;
  }

  /** Looks for the servers beside the looks that come by themselves. */
  look(): Promise<void> {
    return this.#watch.look();
  }

  /** Tells the person how the messages fare, with the program that was found, its version and what kept the extension from starting it, and gives what was told. */
  report({ noStart, program, version }: Pick<Findings, "noStart" | "program" | "version">): Report {
    const isUnanswered = this.#context.isIdle() && this.delivery.isLastOnTheBranchUnanswered;
    const own = report({ noStart, program, version, reach: this.#watch.reach(), isUnanswered, leftOut: this.#leftOut });
    this.tell(own);
    return own;
  }

  /** Tells the person what a doctor says. */
  tell({ text, allIsWell }: Report): void {
    this.#context.ui.notify(text, allIsWell ? "info" : "warning");
  }

  /** Ends the watch over the servers: takes what they still give, which waits from now on, until the one that an act takes back has closed its inbox, if the act says that there is one, and lets go of the others. */
  async end(takeServerBack: () => boolean, isLeft: boolean): Promise<void> {
    this.delivery.hold(isLeft);
    this.#ending.abort();
    await this.#watch.look();
    const answeringTool = this.#nameOfAnsweringTool();
    this.#answeringTool = () => answeringTool;
    if (takeServerBack()) await this.#watch.closing(this.#machine.giveUpAfter(LONGER_THAN_PI_LETS_A_SERVER_END_MS));
    this.#closing.abort();
  }

  /** Takes a frame that a server had for whom it has joined as, to be shown if the limits admit it. */
  #take(frame: Frame, joined: Joined | undefined): void {
    const to = joined === undefined ? undefined : this.#keptMember.identityOf(joined);
    if (this.#limits.admit(frame.from, frame.body, this.#machine.now())) this.delivery.arrive(peerMessage(frame, to, this.#answeringTool()));
    else this.#leaveOut("byLimits", leftOutByLimits(frame.from));
  }

  /** Gives the name of the tool that answers a message, or nothing where the message may have come from a server under another name. */
  #nameOfAnsweringTool(): string | undefined {
    const isKnown = this.#watch.followsOneServer && this.#isDeclaredAsTheOnlySendTool();
    return isKnown ? SEND_TOOL : undefined;
  }

  /** Tells whether pi declares the extension's send tool to the model and has no send tool of another MCP server. */
  #isDeclaredAsTheOnlySendTool(): boolean {
    return this.#pi.getActiveTools().includes(SEND_TOOL) && !this.#pi.getAllTools().some(({ name }) => isSendToolOfAnotherServer(name));
  }

  /** Warns the person, and says whether pi has taken the warning. */
  #warn(words: string): boolean {
    try {
      this.#context.ui.notify(words, "warning");
      return true;
    } catch {
      return false;
    }
  }

  /** Counts a message that is not shown, telling the first of its kind of which pi takes the word. */
  #leaveOut(kind: "byLimits" | "unreadable", notice: string): void {
    this.#leftOut[kind] += 1;
    if (!this.#isLeavingOutTold[kind]) this.#isLeavingOutTold[kind] = this.#warn(notice);
  }
}
