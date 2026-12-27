import type {
  ExtensionAPI,
  ExtensionContext,
  TurnEndEvent,
  TurnEndEventResult,
} from "@earendil-works/pi-coding-agent";

import { MESSAGE_TYPE, type PeerMessage } from "./message.ts";
import { PutOffRun } from "./put-off-run.ts";

/** A message not yet seen in the session, and whether pi was handed it before. */
interface Waiting {
  readonly message: PeerMessage;
  handedOver: boolean;
}

/** A message a session leaves to the one that follows, and whether pi may still start the run it put off for it. */
export interface LeftMessage {
  readonly message: PeerMessage;
  readonly isPutOff: boolean;
}

/** Puts messages into one session and holds each until the session keeps it, since pi drops what waits in its own queue at Escape. */
export class Delivery {
  readonly #pi: Pick<ExtensionAPI, "sendMessage" | "sendUserMessage">;
  readonly #session: Pick<ExtensionContext, "isIdle" | "sessionManager">;
  #waiting: Waiting[] = [];
  #putOff: PutOffRun | undefined;

  constructor(
    pi: Pick<ExtensionAPI, "sendMessage" | "sendUserMessage">,
    session: Pick<ExtensionContext, "isIdle" | "sessionManager">,
  ) {
    this.#pi = pi;
    this.#session = session;
  }

  /** Wakes an idle session with a message, and holds the message in one that is not. */
  arrive(message: PeerMessage): void {
    const waiting = { message, handedOver: false };
    this.#waiting.push(waiting);
    if (this.#session.isIdle() && !this.#isHeldUp) this.#put([waiting], { wake: true });
  }

  /** Takes over what an ended session left, to be put in without a turn unless pi put off its run and dropped it. */
  inherit(left: readonly LeftMessage[]): void {
    this.#waiting.push(...left.map(({ message }) => ({ message, handedOver: true })));
    const putOff = left.find(({ isPutOff }) => isPutOff);
    if (putOff !== undefined) this.#putOff = new PutOffRun(putOff.message, this.#pi);
  }

  /** Learns that pi starts a run, and whether with a message it had put off until then. */
  runStarts(startedBy: unknown): void {
    if (startedBy === this.#putOff?.message.details) this.#putOff = undefined;
  }

  /** Learns that pi took the question it was asked about a run it had put off. */
  hearAnswer(): void {
    this.#putOff?.hearAnswer();
  }

  /** Hands over what waits as a turn ends, once its tool calls are done and before the next request, but not to a model that has just failed. */
  joinTurnEnd(turn: Pick<TurnEndEvent, "entries" | "outcome">): TurnEndEventResult {
    this.#forgetKept();
    if (this.#waiting.length === 0 || this.#isHeldUp || turn.outcome === "error") return {};
    for (const waiting of this.#waiting) waiting.handedOver = true;
    return { entries: [...turn.entries, ...this.#waiting.map(({ message }) => message)], continue: true };
  }

  /** Puts what still waits into a session whose run a person has just stopped, without a turn. */
  joinInterruptedSession(): void {
    this.#forgetKept();
    if (!this.#isHeldUp) this.#put(this.#waiting, { wake: false });
  }

  /** Puts what still waits into an idle session, waking it only for a message pi was not handed before or dropped untried. */
  joinIdleSession(): void {
    this.#forgetKept();
    if (!this.#session.isIdle()) return;
    if (this.#putOff?.look() === "dropped") this.#takeBack(this.#putOff);
    if (this.#isHeldUp) return;
    this.#put(this.#waiting, { wake: this.#waiting.some(({ handedOver }) => !handedOver) });
  }

  /** Puts what still waits into a session that ends, without a turn, and gives what the session did not take; a run pi put off outlives a reload alone. */
  joinEndingSession({ reloads }: { reloads: boolean }): LeftMessage[] {
    this.#forgetKept();
    const putOff = reloads ? this.#putOff?.message : undefined;
    this.#put(this.#waiting.filter(({ message }) => message !== putOff), { wake: false });
    this.#forgetKept();
    return this.#waiting.splice(0).map(({ message }) => ({ message, isPutOff: message === putOff }));
  }

  /** Whether pi put off the run a message is to start, behind which the others wait so that each is shown once and in order. */
  get #isHeldUp(): boolean {
    return this.#putOff !== undefined;
  }

  /** Holds the message of a run pi dropped as one that pi was never handed. */
  #takeBack({ message }: PutOffRun): void {
    this.#putOff = undefined;
    for (const waiting of this.#waiting) if (waiting.message === message) waiting.handedOver = false;
  }

  /** Drops each waiting message that the session keeps by now. */
  #forgetKept(): void {
    if (this.#waiting.length === 0) return;
    const kept = new Set(
      this.#session.sessionManager
        .getEntries()
        .map((entry) =>
          entry.type === "custom_message" && entry.customType === MESSAGE_TYPE
            ? (entry.details as PeerMessage["details"]).id
            : undefined,
        ),
    );
    this.#waiting = this.#waiting.filter(({ message }) => !kept.has(message.details.id));
  }

  /** Sends messages to pi, the last of which starts a turn where the session is to wake; pi puts that one off while other extensions handle a run's end. */
  #put(messages: readonly Waiting[], { wake }: { wake: boolean }): void {
    for (const [index, waiting] of messages.entries()) {
      waiting.handedOver = true;
      this.#pi.sendMessage(waiting.message, { triggerTurn: wake && index === messages.length - 1 });
    }
    const last = messages.at(-1);
    if (wake && last !== undefined && this.#session.isIdle()) this.#putOff = new PutOffRun(last.message, this.#pi);
  }
}
