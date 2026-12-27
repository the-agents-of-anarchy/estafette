import { type Frame, followInbox, type InboxEvents } from "./inbox.ts";
import type { Machine } from "./machine.ts";
import { findServers } from "./servers.ts";

const NOT_TRIED = "not tried yet";

/** Whether the messages of this pi's servers reach the session. */
export type Reach =
  | { readonly kind: "shown"; readonly pid: number }
  | { readonly kind: "no server" }
  | { readonly kind: "not connected"; readonly pid: number; readonly cause: string };

/** One server, by the number of the last message taken from it and, while no connection stands, why. */
interface Followed {
  lastSeq: number;
  brokenBy: string | undefined;
  readonly ended: AbortController;
}

/** Follows every server this pi runs, each from the last number seen of that very process, since a new one numbers from one again. */
export class ServerWatch {
  readonly #environment: Machine["environment"];
  readonly #events: Omit<InboxEvents, "closed">;
  readonly #session: AbortSignal;
  readonly #followed = new Map<number, Followed>();

  constructor(environment: Machine["environment"], events: Omit<InboxEvents, "closed">, session: AbortSignal) {
    this.#environment = environment;
    this.#events = events;
    this.#session = session;
  }

  /** Finds the servers that run now, lets go of those that ended and connects to each that is not connected. */
  async look(): Promise<void> {
    const servers = await findServers(this.#environment);
    for (const [pid, { ended }] of this.#followed) {
      if (servers.some((server) => server.pid === pid)) continue;
      this.#followed.delete(pid);
      ended.abort();
    }
    await Promise.all(servers.map(({ pid, socket }) => this.#connect(socket, this.#followedAs(pid))));
  }

  /** Tells how the last look left the servers, naming one that is not connected before one that is. */
  reach(): Reach {
    let reach: Reach = { kind: "no server" };
    for (const [pid, { brokenBy }] of this.#followed) {
      if (brokenBy !== undefined) return { kind: "not connected", pid, cause: brokenBy };
      reach = { kind: "shown", pid };
    }
    return reach;
  }

  #followedAs(pid: number): Followed {
    const followed = this.#followed.get(pid) ?? { lastSeq: 0, brokenBy: NOT_TRIED, ended: new AbortController() };
    this.#followed.set(pid, followed);
    return followed;
  }

  async #connect(socket: string, followed: Followed): Promise<void> {
    if (followed.brokenBy === undefined) return;
    followed.brokenBy = undefined;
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
