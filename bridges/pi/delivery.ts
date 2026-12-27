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

  constructor(pi: Pick<ExtensionAPI, "sendMessage">, session: Pick<ExtensionContext, "isIdle" | "sessionManager">) {
    this.#pi = pi;
    this.#session = session;
  }

  /** Wakes an idle session with a message, and holds the message in one that is not. */
  arrive(message: PeerMessage): void {
    const waiting = { message, handedOver: false };
    this.#waiting.push(waiting);
    if (this.#session.isIdle()) this.#put([waiting], { wake: true });
  }

  /** Hands over what waits as a turn ends, once its tool calls are done and before the next request, but not to a model that has just failed. */
  joinTurnEnd(turn: Pick<TurnEndEvent, "entries" | "outcome">): TurnEndEventResult {
    this.#forgetKept();
    if (this.#waiting.length === 0 || turn.outcome === "error") return {};
    for (const waiting of this.#waiting) waiting.handedOver = true;
    return { entries: [...turn.entries, ...this.#waiting.map(({ message }) => message)], continue: true };
  }

  /** Puts what still waits into a session whose run a person has just stopped, without a turn. */
  joinInterruptedSession(): void {
    this.#forgetKept();
    this.#put(this.#waiting, { wake: false });
  }

  /** Puts what still waits into an idle session, waking it only for a message pi was not handed before. */
  joinIdleSession(): void {
    this.#forgetKept();
    if (!this.#session.isIdle()) return;
    this.#put(this.#waiting, { wake: this.#waiting.some(({ handedOver }) => !handedOver) });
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

  /** Sends messages to pi, the last of which starts a turn where the session is to wake. */
  #put(messages: readonly Waiting[], { wake }: { wake: boolean }): void {
    for (const [index, waiting] of messages.entries()) {
      waiting.handedOver = true;
      this.#pi.sendMessage(waiting.message, { triggerTurn: wake && index === messages.length - 1 });
    }
  }
}
