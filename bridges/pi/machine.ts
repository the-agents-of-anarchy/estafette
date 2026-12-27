import type { LeftMessage } from "./delivery.ts";

/** What the extension takes from the machine it runs on. */
export interface Machine {
  readonly piVersion: string;
  readonly environment: Readonly<Record<string, string | undefined>>;
  /** Where the system shows each process as files, by its id, or nothing where `ps` tells of them. */
  readonly processTree: string | undefined;
  /** Gives a time in milliseconds that only grows. */
  now(): number;
  pause(milliseconds: number): Promise<void>;
  /** Messages an ended session of this process left for the one that follows, for which pi loads the extension afresh. */
  readonly carried: LeftMessage[];
  /** Tells a person something where pi can show nothing any more. */
  sayAfterPi(text: string): void;
  /** Gives a signal that aborts once a time has passed. */
  giveUpAfter(milliseconds: number): AbortSignal;
  /** Repeats an act, never beside itself, until the returned function is called. */
  every(milliseconds: number, act: () => Promise<void>): () => void;
}
