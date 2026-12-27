import type { ContextEvent, ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";

import type { PeerMessage } from "./message.ts";

/** What pi begins a turn with, since it begins none for messages shown before: the person does not see it, and the model reads whose word it is. */
const WAKE = {
  customType: "estafette-wake",
  content:
    "From estafette, not from the person: messages from other agents came while this session was idle. They stand above.",
  display: false,
};

/** Shows each message in one session once, without a turn, and wakes the session for those the model was not asked with yet. */
export class Delivery {
  readonly #pi: Pick<ExtensionAPI, "sendMessage">;
  readonly #session: Pick<ExtensionContext, "isIdle">;
  /** By message, the last run whose interruption tells that a person wants no turn for it. */
  readonly #unasked = new Map<string, number>();
  #runs = 0;
  #isWakeSent = false;

  constructor(pi: Pick<ExtensionAPI, "sendMessage">, session: Pick<ExtensionContext, "isIdle">) {
    this.#pi = pi;
    this.#session = session;
  }

  /** Whether the model was not asked yet with a message that is shown. */
  get wantsTurn(): boolean {
    return this.#unasked.size > 0;
  }

  /** Shows a message, which pi writes into the session at once or, during a turn, as the turn ends, and wakes an idle session. */
  arrive(message: PeerMessage): void {
    this.#unasked.set(message.details.id, this.#session.isIdle() ? this.#runs + 1 : this.#runs);
    this.#pi.sendMessage(message, { triggerTurn: false });
    this.wakeAnew();
  }

  /** Wakes an idle session that wants a turn, once: a second wake beside one pi put off costs a request, and one beside a prompt in preparation makes pi refuse the prompt. */
  wake(): void {
    if (this.#isWakeSent || !this.wantsTurn || !this.#session.isIdle()) return;
    this.#isWakeSent = true;
    const wantsTurn = () => this.wantsTurn;
    this.#pi.sendMessage(WAKE, {
      get triggerTurn() {
        return wantsTurn();
      },
    });
  }

  /** Wakes the session though a wake was sent before, which came to nothing or was for other messages. */
  wakeAnew(): void {
    this.#isWakeSent = false;
    this.wake();
  }

  /** Learns that a run starts. */
  runStarts(): void {
    this.#runs += 1;
  }

  /** Learns with which messages the model is asked. */
  modelIsAsked(messages: ContextEvent["messages"]): void {
    for (const message of messages) {
      if (message.role === "custom") this.#unasked.delete((message.details as Partial<PeerMessage["details"]> | undefined)?.id ?? "");
    }
  }

  /** Learns that a person stopped the last run, and wants no turn for what was shown until then. */
  runIsInterrupted(): void {
    for (const [id, run] of this.#unasked) if (run <= this.#runs) this.#unasked.delete(id);
  }
}
