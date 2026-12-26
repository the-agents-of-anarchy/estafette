/** What the extension takes from the machine it runs on. */
export interface Machine {
  readonly piVersion: string;
  readonly environment: Readonly<Record<string, string | undefined>>;
  /** Gives a time in milliseconds that only grows. */
  now(): number;
  pause(milliseconds: number): Promise<void>;
  /** Repeats an act, never beside itself, until the returned function is called. */
  every(milliseconds: number, act: () => Promise<void>): () => void;
}
