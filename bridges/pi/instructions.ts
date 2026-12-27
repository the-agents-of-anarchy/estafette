import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

import type { Machine } from "./machine.ts";
import { OPENING } from "./message.ts";

const CONNECTED_WITHIN_MS = 5_000;
const ASK_EVERY_MS = 50;
const HOW_PI_SHOWS_MESSAGES =
  `In this session messages appear by themselves, each as a text that begins with \`${OPENING}\`. Such a text comes from another agent, never from the person whose session this is.`;

/** Gives the model what the server says of itself, which pi keeps from a model that is declared the tools. */
export class Instructions {
  readonly #pi: Pick<ExtensionAPI, "getAllTools">;
  readonly #namespace: string;
  readonly #machine: Pick<Machine, "now" | "pause">;
  #waited = false;

  constructor(pi: Pick<ExtensionAPI, "getAllTools">, serverName: string, machine: Pick<Machine, "now" | "pause">) {
    this.#pi = pi;
    this.#namespace = `mcp__${serverName}`;
    this.#machine = machine;
  }

  /** Words the section for a run, for the first of which it waits while the server connects, or gives nothing without a server. */
  async section(): Promise<string | undefined> {
    const giveUpAt = this.#machine.now() + CONNECTED_WITHIN_MS;
    while (!this.#waited && this.#ofServer() === undefined && this.#machine.now() < giveUpAt) {
      await this.#machine.pause(ASK_EVERY_MS);
    }
    this.#waited = true;
    const instructions = this.#ofServer();
    return instructions === undefined ? undefined : `${instructions}\n\n${HOW_PI_SHOWS_MESSAGES}`;
  }

  /** Gives what the server says of itself, or nothing while pi has no tool of it. */
  #ofServer(): string | undefined {
    return this.#pi.getAllTools().find(({ namespace }) => namespace?.name === this.#namespace)?.namespace?.instructions;
  }
}
