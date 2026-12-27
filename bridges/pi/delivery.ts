import type { ExtensionAPI, ExtensionContext, SessionEntry, SessionMessageEntry } from "@earendil-works/pi-coding-agent";

import { MESSAGE_TYPE, type PeerMessage } from "./message.ts";

type Answer = SessionMessageEntry & { message: { role: "assistant" } };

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
  readonly #session: Pick<ExtensionContext, "isIdle">;
  readonly #sessionManager: Pick<ExtensionContext["sessionManager"], "getBranch">;
  readonly #waiting: PeerMessage[] = [];
  #isLeft = false;

  constructor(pi: Pick<ExtensionAPI, "sendMessage">, session: Pick<ExtensionContext, "isIdle" | "sessionManager">) {
    this.#pi = pi;
    this.#session = session;
    this.#sessionManager = session.sessionManager;
  }

  /** Whether the model gave no answer since the last message on the branch, a failed or stopped one included. */
  get isUnanswered(): boolean {
    return this.#findUnanswered(isPeerMessage) !== undefined;
  }

  /** Whether the model's last answer on the branch is a failed one. */
  get isAnswerFailed(): boolean {
    return this.#sessionManager.getBranch().findLast(isAnswer)?.message.stopReason === "error";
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

  /** Starts a turn for the last message if it is unanswered, and still is when pi takes up a wake it put off, whatever came after it. */
  wake(): void {
    const message = this.#findUnanswered(isPeerMessage);
    if (message === undefined) return;
    const isWanted = () => !this.#isLeft && this.#findUnanswered(({ id }) => id === message.id) !== undefined;
    this.#pi.sendMessage(WAKE, {
      get triggerTurn() {
        return isWanted();
      },
    });
  }

  /** Takes back a wake that pi has put off, since the session is left. */
  leave(): void {
    this.#isLeft = true;
  }

  /** Shows what waits as a run is about to end, and tells whether the run is to go on for an answer. */
  joinRunsEnd(): boolean {
    const isShowing = this.#waiting.length > 0;
    this.show();
    return isShowing || this.isUnanswered;
  }

  /** Finds the last such entry on the branch, unless the model answered after it. */
  #findUnanswered(isSought: (entry: SessionEntry) => boolean): SessionEntry | undefined {
    const last = this.#sessionManager.getBranch().findLast((entry) => isAnswer(entry) || isSought(entry));
    return last === undefined || isAnswer(last) ? undefined : last;
  }
}

/** Tells whether an entry of the session is an answer of the model. */
function isAnswer(entry: SessionEntry): entry is Answer {
  return entry.type === "message" && entry.message.role === "assistant";
}

/** Tells whether an entry of the session is a message of another agent. */
function isPeerMessage(entry: SessionEntry): boolean {
  return entry.type === "custom_message" && entry.customType === MESSAGE_TYPE;
}
