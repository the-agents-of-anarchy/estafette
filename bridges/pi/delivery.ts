import type { CustomMessageEntry, ExtensionAPI, ExtensionContext, SessionEntry, SessionMessageEntry } from "@earendil-works/pi-coding-agent";

import { MESSAGE_TYPE, type PeerMessage } from "./message.ts";

type Answer = SessionMessageEntry & { message: { role: "assistant" } };
type ShownMessage = CustomMessageEntry & PeerMessage;

/** When the messages came that a wake is for, in words for the model. */
const WHILE_IDLE = "while this session was idle";
const BEFORE_THE_START = "before this session was started or loaded again, and wait for an answer";

/** The entry behind the last answer of a run that the person stopped once it was answered, which pi tells as the run ends and keeps nowhere. */
const STOPPED_ONCE_ANSWERED = "estafette-run-stopped";

/** Holds the messages that pi does not keep yet, and asks pi for all else: whether it is idle, and whether the model answered. */
export class Delivery {
  readonly #pi: Pick<ExtensionAPI, "sendMessage" | "appendEntry">;
  readonly #session: Pick<ExtensionContext, "isIdle" | "mode">;
  readonly #sessionManager: Pick<ExtensionContext["sessionManager"], "getBranch" | "getEntries">;
  /** The messages that stand in no entry of pi's yet. */
  #waiting: PeerMessage[] = [];
  /** Those of them that pi was handed, each with the number of entries the session held by then: pi keeps one at a turn's end or could not keep it. */
  readonly #handed = new Map<PeerMessage, number>();
  /** The number of entries the session held as it took messages over, whose answers were given to none of these. */
  #entriesBeforeTheStart = 0;
  /** The messages taken over and shown that no run has brought to the model yet. */
  #owedAWake: readonly PeerMessage[] = [];
  #isEnding = false;
  #isLeft = false;

  constructor(pi: Pick<ExtensionAPI, "sendMessage" | "appendEntry">, session: Pick<ExtensionContext, "isIdle" | "mode" | "sessionManager">) {
    this.#pi = pi;
    this.#session = session;
    this.#sessionManager = session.sessionManager;
  }

  /** Whether the branch the session goes on with holds no answer behind its last message, whatever the model answered on a branch that was left. */
  get isLastOnTheBranchUnanswered(): boolean {
    const last = this.#sessionManager.getBranch().findLast((entry) => isAnswer(entry) || isPeerMessage(entry));
    return last !== undefined && isPeerMessage(last);
  }

  /** Whether pi runs for a script that reads the last answer once its prompts are over, as text or as events, so that nothing may stand behind that answer and no turn be begun for a message. */
  get #isPrinting(): boolean {
    return this.#session.mode === "print" || this.#session.mode === "json";
  }

  /** Takes over the messages that the session before left unanswered: shows each that the branch does not hold already, and owes them one wake, for which a prompt sent as the session starts goes first. */
  takeOver(messages: readonly PeerMessage[]): void {
    if (messages.length === 0) return;
    const held = new Set(this.#sessionManager.getBranch().filter(isPeerMessage).map(({ details }) => details.id));
    this.#waiting.push(...messages.filter(({ details }) => !held.has(details.id)));
    this.show();
    this.#entriesBeforeTheStart = this.#sessionManager.getEntries().length;
    this.#owedAWake = messages;
  }

  /** Takes a message, to be shown at once in an idle session. */
  arrive(message: PeerMessage): void {
    this.#waiting.push(message);
    this.deliver();
  }

  /** Shows what waits in an idle session and wakes it; in any other, pi may be changing the branch. */
  deliver(): void {
    if (this.#isEnding || this.#isPrinting || this.#waiting.length + this.#owedAWake.length === 0 || !this.#session.isIdle()) return;
    this.#letGoOfTheKept();
    const waited = this.#waiting.length;
    if (waited + this.#owedAWake.length === 0) return;
    this.show();
    if (waited > 0 && this.#waiting.length === waited) return;
    this.wake(this.#owedAWake.length > 0 ? BEFORE_THE_START : WHILE_IDLE);
    this.#owedAWake = [];
  }

  /** Hands pi what waits, without a turn, and lets go of what it keeps by then. */
  show(): void {
    this.#letGoOfTheKept();
    for (const message of this.#waiting) {
      if (this.#handed.has(message)) continue;
      this.#handed.set(message, this.#sessionManager.getEntries().length);
      this.#pi.sendMessage(message, { triggerTurn: false });
    }
    this.#letGoOfTheKept();
  }

  /** Lets go of the messages that pi keeps since it was handed them, and in an idle session takes back those that it could not keep. */
  #letGoOfTheKept(): void {
    if (this.#handed.size === 0) return;
    const entries = this.#sessionManager.getEntries();
    const isKept = (message: PeerMessage) =>
      entries.slice(this.#handed.get(message) ?? entries.length).some((entry) => isPeerMessage(entry) && entry.details.id === message.details.id);
    this.#waiting = this.#waiting.filter((message) => !isKept(message));
    const isIdle = this.#session.isIdle();
    for (const message of this.#handed.keys()) if (isIdle || !this.#waiting.includes(message)) this.#handed.delete(message);
  }

  /** Starts a turn if a message waits for the model and, where pi puts the wake off while it handles a run's end and asks again, only if one still does then and that run was not cut short. */
  wake(cameWhen: string = WHILE_IDLE): void {
    let hasSendReturned = false;
    const isWanted = () => !this.#isLeft && this.#isMessageWaiting() && !(hasSendReturned && this.#isRunCutShort());
    if (!isWanted()) return;
    this.#pi.sendMessage(wakeFor(cameWhen), {
      get triggerTurn() {
        return isWanted();
      },
    });
    hasSendReturned = true;
  }

  /** Shows what waits as pi tells that a run is over, and wakes the session after one that ended well or notes a stop that no answer shows. */
  settle(isStopped: boolean): void {
    if (this.#isPrinting) return;
    this.show();
    if (this.#isRunCutShort()) return;
    if (isStopped) this.#pi.appendEntry(STOPPED_ONCE_ANSWERED);
    else this.wake();
  }

  /** Lets what arrives from now on wait, since the session ends, and takes back a wake that pi has put off where the session is left. */
  hold(isLeft: boolean): void {
    this.#isEnding = true;
    this.#isLeft = isLeft;
  }

  /** Shows what waits as the session ends, and gives the messages that its model is still to be woken for: in a session that is left each that it has not answered or that pi could not keep, in one that goes on those owed a wake and those that nobody was shown before, unless a run goes on, which takes them up. */
  end(): PeerMessage[] {
    this.#letGoOfTheKept();
    const toWakeFor = [...new Set([...this.#owedAWake, ...this.#waiting])];
    const isIdle = this.#session.isIdle();
    this.show();
    if (this.#isLeft) return [...this.#unanswered(), ...this.#waiting];
    return isIdle ? toWakeFor : [];
  }

  /** Gives the messages on the branch behind which the model gave no answer that came whole. */
  #unanswered(): PeerMessage[] {
    const answered = new Set<string | null>();
    for (const entry of this.#sessionManager.getEntries().toReversed()) {
      if (answered.has(entry.id) || (isAnswer(entry) && !isCutShort(entry))) answered.add(entry.parentId);
    }
    const unanswered = this.#sessionManager.getBranch().filter(isPeerMessage).filter(({ id }) => !answered.has(id));
    return unanswered.map(({ customType, content, display, details }) => ({ customType, content, display, details }));
  }

  /** Shows what waits as a run starts, which brings the model that and all shown before, so that no wake is owed for it any more. */
  joinRunsStart(): void {
    this.#owedAWake = [];
    this.show();
  }

  /** Shows what waits as a turn ends, unless pi may print that turn's answer. */
  joinTurnsEnd(isRequestDue: boolean): void {
    if (isRequestDue || !this.#isPrinting) this.show();
  }

  /** Shows what waits as a run is about to end, and tells whether the run is to go on for an answer. */
  joinRunsEnd(): boolean {
    if (this.#isPrinting) return false;
    this.#letGoOfTheKept();
    const isShowing = this.#waiting.some((message) => !this.#handed.has(message));
    this.show();
    return isShowing || this.#isMessageWaiting();
  }

  /** Tells whether the last run failed or was stopped by the person, by the order in which pi kept what happened, since the person can have left its branch. */
  #isRunCutShort(): boolean {
    const end = this.#sessionManager.getEntries().findLast((entry) => isAnswer(entry) || isStopOnceAnswered(entry));
    return end !== undefined && (!isAnswer(end) || isCutShort(end));
  }

  /** Tells whether the last message on the branch waits for the model, which gave no answer since, a failed or stopped one included and on whatever branch, by the order in which pi kept what happened. */
  #isMessageWaiting(): boolean {
    const message = this.#sessionManager.getBranch().findLast(isPeerMessage);
    const entries = this.#sessionManager.getEntries();
    return message !== undefined && entries.findIndex(({ id }) => id === message.id) > entries.findLastIndex((entry, index) => index >= this.#entriesBeforeTheStart && isAnswer(entry));
  }
}

/** Tells whether an entry of the session is an answer of the model. */
function isAnswer(entry: SessionEntry): entry is Answer {
  return entry.type === "message" && entry.message.role === "assistant";
}

/** Tells whether an answer failed or was stopped by the person. */
function isCutShort({ message: { stopReason } }: Answer): boolean {
  return stopReason === "error" || stopReason === "aborted";
}

/** Tells whether an entry of the session notes that a run was stopped once it was answered. */
function isStopOnceAnswered(entry: SessionEntry): boolean {
  return entry.type === "custom" && entry.customType === STOPPED_ONCE_ANSWERED;
}

/** Tells whether an entry of the session is a message of another agent. */
function isPeerMessage(entry: SessionEntry): entry is ShownMessage {
  return entry.type === "custom_message" && entry.customType === MESSAGE_TYPE;
}

/** Words what pi begins a turn with, since it begins none for messages shown before: the person does not see it, and the model reads whose word it is and when the messages came. */
function wakeFor(cameWhen: string): Parameters<ExtensionAPI["sendMessage"]>[0] {
  const content = `From estafette, not from the person: messages from other agents came ${cameWhen}. They stand above.`;
  return { customType: "estafette-wake", content, display: false };
}
