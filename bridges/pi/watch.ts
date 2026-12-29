import { type Frame, followInbox, type InboxEvents } from "./inbox.ts";
import type { Reach } from "./reach.ts";
import { lookForServers, type MachineOfServers, type SeenBefore } from "./servers.ts";

/** One server, by the number of the last message taken from it and, once its connection closed, why. */
interface Followed {
  lastSeq: number;
  brokenBy: string | undefined;
  readonly ended: AbortController;
}

/** Follows every server this pi runs, each from the last number seen of that very process, since a new one numbers from one again. */
export class ServerWatch {
  readonly #machine: MachineOfServers;
  readonly #events: Omit<InboxEvents, "closed">;
  readonly #session: AbortSignal;
  readonly #followed = new Map<number, Followed>();
  #ofStrangers: SeenBefore["ofStrangers"] = new Map();
  #unseen: string | undefined = "the first look is not over yet";

  constructor(machine: MachineOfServers, events: Omit<InboxEvents, "closed">, session: AbortSignal) {
    this.#machine = machine;
    this.#events = events;
    this.#session = session;
  }

  /** Looks for the servers, lets go of those seen to have ended and connects to each that runs and is not connected. */
  async look(): Promise<void> {
    const { running, ended, unseen, ofStrangers } = await lookForServers(this.#machine, {
      known: this.#followed.keys(),
      ofStrangers: this.#ofStrangers,
    });
    this.#unseen = unseen;
    this.#ofStrangers = ofStrangers;
    for (const pid of ended) {
      this.#followed.get(pid)?.ended.abort();
      this.#followed.delete(pid);
    }
    await Promise.all(running.map(({ pid, socket }) => this.#connect(pid, socket)));
  }

  /** Tells whether one server alone is followed, so that no message can have come from another. */
  get followsOneServer(): boolean {
    return this.#followed.size === 1;
  }

  /** Tells how the last look left the servers, naming one that is not connected before one that is, and what the look could not see before both unless all are connected. */
  reach(): Reach {
    let reach: Reach = this.#unseen === undefined ? { kind: "no server" } : { kind: "unseen", cause: this.#unseen };
    for (const [pid, { brokenBy }] of this.#followed) {
      if (brokenBy !== undefined) {
        return this.#unseen === undefined ? { kind: "not connected", pid, cause: brokenBy } : { kind: "unseen", cause: this.#unseen };
      }
      reach = { kind: "shown", pid };
    }
    return reach;
  }

  /** Follows the inbox of a server, from the last number seen of it, unless it is followed already. */
  async #connect(pid: number, socket: string): Promise<void> {
    const before = this.#followed.get(pid);
    if (before !== undefined && before.brokenBy === undefined) return;
    const followed: Followed = { lastSeq: before?.lastSeq ?? 0, brokenBy: undefined, ended: new AbortController() };
    this.#followed.set(pid, followed);
    const events: InboxEvents = {
      unreadable: this.#events.unreadable,
      frame: (frame: Frame) => {
        followed.lastSeq = frame.seq;
        this.#events.frame(frame);
      },
      closed: (cause) => {
        followed.brokenBy = cause;
      },
    };
    await followInbox(socket, followed.lastSeq, events, AbortSignal.any([this.#session, followed.ended.signal]));
  }
}
