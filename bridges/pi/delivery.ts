import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";

import { MESSAGE_TYPE, type PeerMessage } from "./message.ts";

/** What pi begins a turn with, since it begins none for messages shown before: the person does not see it, and the model reads whose word it is. */
const WAKE = {
  customType: "estafette-wake",
  content:
    "From estafette, not from the person: messages from other agents came while this session was idle. They stand above.",
  display: false,
};

/** Holds the messages pi was not handed yet, and asks pi for all else: whether it is idle, and whether the model answered. */
export class Delivery {
  readonly #pi: Pick<ExtensionAPI, "sendMessage">;
  readonly #session: Pick<ExtensionContext, "isIdle" | "sessionManager">;
  readonly #waiting: PeerMessage[] = [];

  constructor(pi: Pick<ExtensionAPI, "sendMessage">, session: Pick<ExtensionContext, "isIdle" | "sessionManager">) {
    this.#pi = pi;
    this.#session = session;
  }

  /** Whether the model gave no answer since the last message on the branch, a failed or stopped one included. */
  get isUnanswered(): boolean {
    const last = this.#session.sessionManager
      .getBranch()
      .findLast((entry) =>
        entry.type === "message" ? entry.message.role === "assistant" : entry.type === "custom_message" && entry.customType === MESSAGE_TYPE,
      );
    return last?.type === "custom_message";
  }

  /** Takes a message, to be shown at once in an idle session. */
  arrive(message: PeerMessage): void {
    this.#waiting.push(message);
    this.deliver();
  }

  /** Shows what waits in an idle session and wakes it; in any other, pi may be changing the branch. */
  deliver(): void {
    if (this.#waiting.length === 0 || !this.#session.isIdle()) return;
    this.show();
    this.wake();
  }

  /** Puts what waits into the session without a turn. */
  show(): void {
    for (const message of this.#waiting.splice(0)) this.#pi.sendMessage(message, { triggerTurn: false });
  }

  /** Starts a turn for an unanswered message, unless it was answered by the time pi takes up a wake it put off. */
  wake(): void {
    if (!this.isUnanswered) return;
    const isWanted = () => this.isUnanswered;
    this.#pi.sendMessage(WAKE, {
      get triggerTurn() {
        return isWanted();
      },
    });
  }

  /** Shows what waits as a run is about to end, and tells whether the run is to go on for an answer. */
  joinRunsEnd(): boolean {
    const isShowing = this.#waiting.length > 0;
    this.show();
    return isShowing || this.isUnanswered;
  }
}
