import { askWhose, type Frame, followInbox } from "./inbox.ts";
import type { Reach, Reaches } from "./reach.ts";
import { lookForServers, type MachineOfServers, type SeenBefore, type Server } from "./servers.ts";
import type { Membership, Whose } from "./whose.ts";

/** How many looks go by for each one that asks about the sockets of strangers too, so that a server that one look took for a stranger's is found within a minute. */
const LOOKS_FOR_EACH_WHOLE_ONE = 30;
const SAYS_WHOSE_IT_IS_WITHIN_MS = 5_000;

/** As whom a server has joined, which it does once in its life. */
export type Joined = Extract<Membership, { readonly kind: "joined" }>;

/** The session that servers are watched for: the mark its own server is handed, whether it had a name as it started, and whether pi has a server under the extension's name wherever the extension registered one. */
export interface WatchedSession {
  readonly mark: string;
  readonly hadAName: boolean;
  readonly isServed: () => boolean;
}

/** What following the servers gives: each word of the session's own on its place in a network, or nothing once that is connected no more, each message, with whom it was sent to where the session's own took it and has said so, and whom those were sent to that it took before it said so. */
export interface ServerEvents {
  readonly ownIs: (membership: Membership | undefined) => void;
  readonly frame: (frame: Frame, to: Joined | undefined) => void;
  readonly sentTo: (to: Joined, ids: readonly string[]) => void;
  readonly unreadable: () => void;
}

/** One server of this session, or one that did not say whose it is: the number of the last message taken from it, the messages it took before it said as whom, by their ids, what it said last or why it is not connected, as whom it has joined, and whether it is the session's own by its mark, where it has said so. */
interface Followed {
  lastSeq: number;
  takenForNobodyYet: readonly string[];
  link: { readonly whose: Whose } | { readonly brokenBy: string };
  joined: Joined | undefined;
  readonly isOwn: boolean | undefined;
  readonly ended: AbortController;
}

/** Follows the servers this pi runs for one session, which are those with its mark and those without any, each from the last number seen of that very process, since a new one numbers from one again. */
export class ServerWatch {
  readonly #machine: MachineOfServers;
  readonly #session: WatchedSession;
  readonly #events: ServerEvents;
  readonly #closing: AbortSignal;
  readonly #followed = new Map<number, Followed>();
  #hadAName: boolean;
  /** The server found last to be the session's own by its mark, gone or not. */
  #own: Followed | undefined;
  #ofStrangers: SeenBefore["ofStrangers"] = new Map();
  #looks = 0;
  #unseen: string | undefined = "the first look is not over yet";
  #tellClosed: () => void = () => {};
  #lastLook = Promise.resolve();

  constructor(machine: MachineOfServers, session: WatchedSession, events: ServerEvents, closing: AbortSignal) {
    this.#machine = machine;
    this.#session = session;
    this.#events = events;
    this.#closing = closing;
    this.#hadAName = session.hadAName;
  }

  /** Looks for the servers once the look before is over, so that none is under way behind the last one. */
  look(): Promise<void> {
    this.#lastLook = this.#lastLook.then(() => this.#look());
    return this.#lastLook;
  }

  /** Lets go of the servers seen to have ended and connects to each of this session's that runs and is not connected. */
  async #look(): Promise<void> {
    if (this.#looks % LOOKS_FOR_EACH_WHOLE_ONE === 0) this.#ofStrangers = new Map();
    this.#looks += 1;
    const { running, ended, unseen, ofStrangers } = await lookForServers(this.#machine, {
      known: this.#followed.keys(),
      ofStrangers: this.#ofStrangers,
    });
    for (const pid of ended) this.#letGo(pid);
    const patience = this.#machine.giveUpAfter(SAYS_WHOSE_IT_IS_WITHIN_MS);
    const ofOtherSessions = await Promise.all(running.map((server) => this.#connect(server, patience)));
    this.#unseen = unseen;
    this.#ofStrangers = new Map([...ofStrangers, ...ofOtherSessions.flat()]);
  }

  /** Waits until the connection to the session's own server closes, by when all that it gave was taken, or until the patience ends; at once where that is not open. */
  closing(patience: AbortSignal): Promise<void> {
    if (this.#own === undefined || "brokenBy" in this.#own.link) return Promise.resolve();
    return new Promise((over) => {
      this.#tellClosed = over;
      patience.addEventListener("abort", () => over());
    });
  }

  /** Tells whether one server alone is followed, so that no message can have come from another. */
  get followsOneServer(): boolean {
    return this.#followed.size === 1;
  }

  /** Tells how the last look left the session's own server and each other one. */
  reaches(): Reaches {
    const isOwn = this.#tellsTheOwn();
    const followed = [...this.#followed].map(([pid, server]) => ({ isOwn: isOwn(server), reach: this.#reachOf(pid, server) }));
    const reachesOf = (own: boolean) => followed.filter((server) => server.isOwn === own).map(({ reach }) => reach);
    return { own: this.#reachOfTheOwn(reachesOf(true)), others: reachesOf(false) };
  }

  /** Gives what tells the session's own server from the others: its mark once that was seen, till then that none has said whose it is, and where pi has a server under the extension's name, which may be one of the person's in its place, nothing. */
  #tellsTheOwn(): (server: Followed) => boolean {
    if (this.#own !== undefined) return ({ isOwn }) => isOwn === true;
    const isServed = this.#session.isServed();
    return ({ isOwn }) => isServed || isOwn === undefined;
  }

  /** Tells how the servers are reached of which each may be the session's own: what the last look could not see where not all are connected, else one that is not connected, one that is out of the network it was in or was to join, one that is in a network, or any other, the first there is. */
  #reachOfTheOwn(reaches: readonly Reach[]): Reach {
    const broken = reaches.find(({ kind }) => kind === "not connected");
    if (this.#unseen !== undefined && (broken !== undefined || reaches.length === 0)) return { kind: "unseen", cause: this.#unseen };
    const out = reaches.find((reach) => reach.kind === "not joined" && reach.hadAName);
    return broken ?? out ?? reaches.find(({ kind }) => kind === "shown") ?? reaches[0] ?? { kind: "no server" };
  }

  /** Tells how one server is reached. */
  #reachOf(pid: number, { link, isOwn, joined }: Followed): Reach {
    if ("brokenBy" in link) return { kind: "not connected", pid, cause: link.brokenBy };
    const { membership } = link.whose;
    switch (membership.kind) {
      case "joined":
        return { kind: "shown", pid };
      case "joining":
        return { kind: "joining", pid, name: membership.name };
      case "not joined":
        return { kind: "not joined", pid, refusal: membership.refusal, hadAName: joined !== undefined || (isOwn === true && this.#hadAName) };
    }
  }

  /** Connects to a server unless it is connected already, and gives its socket to be passed over where it is another session's. */
  async #connect({ pid, socket, file }: Server, patience: AbortSignal): Promise<[number, string][]> {
    const before = this.#followed.get(pid);
    if (before !== undefined && "whose" in before.link) return [];
    const link = await askWhose(socket, AbortSignal.any([this.#closing, patience])).then(
      (whose) => ({ whose }),
      (failure: Error) => ({ brokenBy: failure.message }),
    );
    this.#letGo(pid);
    if ("whose" in link && !this.#isOfThisSession(link.whose)) return file === undefined ? [] : [[pid, file]];
    const isOwn = "whose" in link ? link.whose.sessionMark === this.#session.mark : before?.isOwn;
    const { lastSeq = 0, takenForNobodyYet = [], joined } = before ?? {};
    const followed: Followed = { lastSeq, takenForNobodyYet, link, joined, isOwn, ended: new AbortController() };
    this.#followed.set(pid, followed);
    if (isOwn) this.#own = followed;
    if ("whose" in link) await this.#follow(socket, followed, patience);
    return [];
  }

  /** Tells whether a server was started for this session, or by the person for any. */
  #isOfThisSession({ sessionMark }: Whose): boolean {
    return sessionMark === undefined || sessionMark === this.#session.mark;
  }

  /** Follows the inbox of a server from the last number seen of it. */
  #follow(socket: string, followed: Followed, patience: AbortSignal): Promise<void> {
    const events = {
      whose: (whose: Whose) => this.#hear(followed, whose),
      frame: (frame: Frame) => {
        followed.lastSeq = frame.seq;
        if (followed.isOwn && followed.joined === undefined) followed.takenForNobodyYet = [...followed.takenForNobodyYet, frame.id];
        this.#events.frame(frame, followed.isOwn ? followed.joined : undefined);
      },
      unreadable: this.#events.unreadable,
      closed: (cause: string) => {
        followed.link = { brokenBy: cause };
        if (followed !== this.#own || this.#closing.aborted) return;
        this.#events.ownIs(undefined);
        this.#tellClosed();
      },
    };
    return followInbox(socket, followed.lastSeq, events, AbortSignal.any([this.#closing, followed.ended.signal]), patience);
  }

  /** Takes what a server says of whose it is, and tells what the session's own says of its place in a network. */
  #hear(followed: Followed, whose: Whose): void {
    followed.link = { whose };
    if (whose.membership.kind === "joined") followed.joined = whose.membership;
    if (followed !== this.#own) return;
    this.#hadAName ||= followed.joined !== undefined;
    this.#events.ownIs(whose.membership);
    if (followed.joined === undefined || followed.takenForNobodyYet.length === 0) return;
    this.#events.sentTo(followed.joined, followed.takenForNobodyYet);
    followed.takenForNobodyYet = [];
  }

  /** Ends the connection to a server, if there is one, and forgets the server. */
  #letGo(pid: number): void {
    this.#followed.get(pid)?.ended.abort();
    this.#followed.delete(pid);
  }
}
