const LONGEST_START_MS = 10_000;

/** What keeps messages from the session, by its kind and in words for the person. */
export interface Fault {
  readonly kind: string;
  readonly words: string;
}

/** Decides when a fault is told unasked: once it has outlasted a server's start, and once until it is over or another kind of fault is in its place. */
export class Alarm {
  readonly #tell: (words: string) => boolean;
  #heard: { readonly kind: string; readonly since: number } | undefined;
  #told = false;

  /** Takes what tells the person, and says whether it was told. */
  constructor(tell: (words: string) => boolean) {
    this.#tell = tell;
  }

  /** Takes what keeps messages from being shown at this time, or nothing while all is well. */
  hear(fault: Fault | undefined, now: number): void {
    if (fault === undefined || fault.kind !== this.#heard?.kind) {
      this.#heard = fault === undefined ? undefined : { kind: fault.kind, since: now };
      this.#told = false;
    }
    if (fault === undefined || this.#heard === undefined || this.#told || now - this.#heard.since < LONGEST_START_MS) return;
    this.#told = this.#tell(fault.words);
  }
}
