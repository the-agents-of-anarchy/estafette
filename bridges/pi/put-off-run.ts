import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

import type { PeerMessage } from "./message.ts";

const LOOKS_ANSWERED_BEFORE_A_DROP = 10;

/** What pi is asked, as an input this extension handles itself, so that neither the session nor the model takes it. */
export const QUESTION = "estafette asks whether pi is done with the end of its last run";

/** A run that pi put off while extensions handle a run's end, which pi starts later or drops without a word when it refuses another it put off before. */
export class PutOffRun {
  readonly message: PeerMessage;
  readonly #pi: Pick<ExtensionAPI, "sendUserMessage">;
  #isAnswered = false;
  #looksAnswered = 0;

  constructor(message: PeerMessage, pi: Pick<ExtensionAPI, "sendUserMessage">) {
    this.message = message;
    this.#pi = pi;
  }

  /** Learns that pi took the question, which it puts off too while a run's end is handled. */
  hearAnswer(): void {
    this.#isAnswered = true;
  }

  /** Looks for the run in an idle session: pi has dropped it once so many looks found pi done with the last run's end, longer than it prepares another run. */
  look(): "to come" | "dropped" {
    if (this.#isAnswered) this.#looksAnswered += 1;
    if (this.#looksAnswered === LOOKS_ANSWERED_BEFORE_A_DROP) return "dropped";
    this.#isAnswered = false;
    this.#pi.sendUserMessage(QUESTION);
    return "to come";
  }
}
