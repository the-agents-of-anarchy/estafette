const SHOWN_IN_A_WINDOW = 10;
const WINDOW_MS = 60_000;
const SAME_BODY_QUIET_MS = 30_000;

/** The limits in words, for a person. */
export const LIMITS_IN_WORDS = `at most ${SHOWN_IN_A_WINDOW} a minute from one sender are shown, and no text twice within ${SAME_BODY_QUIET_MS / 1000} seconds`;

interface Sender {
  readonly shownAt: number[];
  readonly lastBody: string;
  readonly lastBodyAt: number;
}

/** Holds each sender to the rate limit of spec 3.12. */
export class Limits {
  readonly #senders = new Map<string, Sender>();

  /** Decides whether a message received at this time may be shown. */
  admit(from: string, body: string, now: number): boolean {
    const before = this.#senders.get(from);
    const shownAt = (before?.shownAt ?? []).filter((at) => now - at < WINDOW_MS);
    const repeats = before?.lastBody === body && now - before.lastBodyAt < SAME_BODY_QUIET_MS;
    const admitted = shownAt.length < SHOWN_IN_A_WINDOW && !repeats;
    if (admitted) shownAt.push(now);
    this.#senders.set(from, { shownAt, lastBody: body, lastBodyAt: now });
    return admitted;
  }
}
