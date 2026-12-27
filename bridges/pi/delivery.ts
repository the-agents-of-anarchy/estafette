import type {
  ExtensionAPI,
  ExtensionContext,
  TurnEndEvent,
  TurnEndEventResult,
} from "@earendil-works/pi-coding-agent";

import { MESSAGE_TYPE, type PeerMessage } from "./message.ts";

/** A message not yet seen in the session, and whether pi was handed it before. */
interface Waiting {
  readonly message: PeerMessage;
  handedOver: boolean;
}

/** Puts messages into one session and holds each until the session keeps it, since pi drops what waits in its own queue at Escape. */
export class Delivery {
  readonly #pi: Pick<ExtensionAPI, "sendMessage">;
  readonly #session: Pick<ExtensionContext, "isIdle" | "sessionManager">;
  #waiting: Waiting[] = [];
  #startsRunLater: Waiting | undefined;

  constructor(pi: Pick<ExtensionAPI, "sendMessage">, session: Pick<ExtensionContext, "isIdle" | "sessionManager">) {
    this.#pi = pi;
    this.#session = session;
  }

  /** Wakes an idle session with a message, and holds the message in one that is not. */
  arrive(message: PeerMessage): void {
    const waiting = { message, handedOver: false };
    this.#waiting.push(waiting);
    if (this.#session.isIdle() && !this.#isHeldUp) this.#put([waiting], { wake: true });
  }

  /** Takes over what an ended session left, to be put in without a turn. */
  inherit(messages: readonly PeerMessage[]): void {
    this.#waiting.push(...messages.map((message) => ({ message, handedOver: true })));
  }

  /** Learns that pi starts a run, and whether with a message it had put off until then. */
  runStarts(startedBy: unknown): void {
    if (startedBy === this.#startsRunLater?.message.details) this.#startsRunLater = undefined;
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

  /** Puts what still waits into an idle session, waking it only for a message pi was not handed before. */
  joinIdleSession(): void {
    this.#forgetKept();
    if (!this.#session.isIdle() || this.#isHeldUp) return;
    this.#put(this.#waiting, { wake: this.#waiting.some(({ handedOver }) => !handedOver) });
  }

  /** Puts what still waits into a session that ends, without a turn, and gives what the session did not take; a run pi put off outlives a reload alone. */
  joinEndingSession({ reloads }: { reloads: boolean }): PeerMessage[] {
    this.#forgetKept();
    if (reloads) this.#waiting = this.#waiting.filter((waiting) => waiting !== this.#startsRunLater);
    this.#put(this.#waiting, { wake: false });
    this.#forgetKept();
    return this.#waiting.splice(0).map(({ message }) => message);
  }

  /** Whether pi put off the run a message is to start, behind which the others wait so that each is shown once and in order. */
  get #isHeldUp(): boolean {
    return this.#startsRunLater !== undefined;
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
    if (wake && this.#session.isIdle()) this.#startsRunLater = messages.at(-1);
  }
}
