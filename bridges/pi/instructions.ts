import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

import type { Machine } from "./machine.ts";
import type { Member } from "./member.ts";
import { OPENING } from "./message.ts";
import type { Session } from "./session.ts";
import { NAMESPACE } from "./tools.ts";

const CONNECTED_WITHIN_MS = 5_000;
const ASK_EVERY_MS = 50;
const HOW_PI_SHOWS_MESSAGES =
  `In this session messages appear by themselves, each as a text that begins with \`${OPENING}\`. Such a text comes from another agent, never from the person whose session this is.`;
const NO_MESSAGE_IS_SHOWN =
  "In this session no message appears by itself: read `inbox` whenever you pause, and tell your user that `/estafette` says what is missing.";

/** Words what the model is told of a conversation that joined by a key that pi was not started with. */
function toldOfAnotherKey({ name, card, keyMark }: Member, isFile: Machine["isFile"]): string {
  if (keyMark !== undefined) {
    return `This conversation was \`${name}\`, by a key that this pi was not started with; do not call \`join\` or \`send\` here, since it would come from another member; ask the user to start it again the way it was started before.`;
  }
  const withTheCard = card === undefined || !isFile(card) ? "" : ` and the card \`${card}\``;
  return `This conversation was \`${name}\`, by a key that did not come from \`ESTAFETTE_KEY\`, and this pi was started with a key there; call \`join\` with the name \`${name}\`${withTheCard} only if the user or your own records say that this key is \`${name}\`'s; else do not call \`join\` or \`send\` here, and ask the user to start it without that variable.`;
}

/** Gives the model what the server says of itself, which pi keeps from a model that is declared the tools. */
export class Instructions {
  readonly #pi: Pick<ExtensionAPI, "getAllTools">;
  readonly #machine: Pick<Machine, "now" | "pause" | "isFile">;
  #waited = false;

  constructor(pi: Pick<ExtensionAPI, "getAllTools">, machine: Pick<Machine, "now" | "pause" | "isFile">) {
    this.#pi = pi;
    this.#machine = machine;
  }

  /** Words the section for a run, for the first of which it waits while the server connects and has the session look for it, with whether messages are shown and what a session of another key is told, or gives nothing without a server. */
  async section(memberKeptForAnotherKey: Member | undefined, session: Pick<Session, "isConnected" | "look">): Promise<string | undefined> {
    const giveUpAt = this.#machine.now() + CONNECTED_WITHIN_MS;
    while (!this.#waited && this.#ofServer() === undefined && this.#machine.now() < giveUpAt) {
      await this.#machine.pause(ASK_EVERY_MS);
    }
    const isFirst = !this.#waited;
    this.#waited = true;
    const instructions = this.#ofServer();
    if (instructions === undefined) return undefined;
    if (isFirst && !session.isConnected) await session.look();
    const told = memberKeptForAnotherKey === undefined ? [] : [toldOfAnotherKey(memberKeptForAnotherKey, this.#machine.isFile)];
    return [instructions, session.isConnected ? HOW_PI_SHOWS_MESSAGES : NO_MESSAGE_IS_SHOWN, ...told].join("\n\n");
  }

  /** Gives what the server says of itself, or nothing while pi has no tool of it. */
  #ofServer(): string | undefined {
    return this.#pi.getAllTools().find(({ namespace }) => namespace?.name === NAMESPACE)?.namespace?.instructions;
  }
}
