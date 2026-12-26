const LONGEST_START_MS = 10_000;

/** Decides when a fault is told unasked: once it has outlasted a server's start, and once until it is over. */
export class Alarm {
  readonly #tell: (fault: string) => void;
  #since: number | undefined;
  #told = false;

  constructor(tell: (fault: string) => void) {
    this.#tell = tell;
  }

  /** Takes what keeps messages from being shown at this time, or nothing while all is well. */
  hear(fault: string | undefined, now: number): void {
    if (fault === undefined) {
      this.#since = undefined;
      this.#told = false;
      return;
    }
    this.#since ??= now;
    if (this.#told || now - this.#since < LONGEST_START_MS) return;
    this.#told = true;
    this.#tell(fault);
  }
}
