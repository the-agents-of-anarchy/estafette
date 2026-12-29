import { createHash } from "node:crypto";

import type {
  CustomEntry,
  ExtensionAPI,
  SessionEntry,
  SessionManager,
  SessionShutdownEvent,
  ToolResultEvent,
} from "@earendil-works/pi-coding-agent";

import type { Machine } from "./machine.ts";
import type { PeerMessage } from "./message.ts";
import { handedKey } from "./run-without-key.ts";

const ENTRY_TYPE = "estafette-name";
/** The entry in a session that is left which names the messages handed on to another, so that the session, opened again, hands none of them on once more. */
const HANDED_ON = "estafette-messages-handed-on";
const NAME_OF_THE_CARD_IN_A_NOTE = /join again as ([a-z0-9-]+)/;

/** What a session comes back as: the name it has joined under, with the path of the card it named, if it named one, and the mark of the key it joined by, if it was handed one. */
export interface Member {
  readonly name: string;
  readonly card?: string | undefined;
  readonly keyMark: string | undefined;
}

/** A member with the id of the session that is it, since pi copies a session's entries into one that is forked from it. */
interface MemberEntry extends CustomEntry {
  readonly data: Member & { readonly session: string };
}

/** The messages that a session has handed on, by their ids. */
interface HandedOnEntry extends CustomEntry {
  readonly data: { readonly ids: readonly string[] };
}

/** What `join` answers a session that joined: the name the others know it by, and a note where that is not its card's. */
interface Joined {
  readonly joined: string;
  readonly note?: string;
}

type SessionRecord = Pick<SessionManager, "getEntries" | "getSessionId" | "getSessionFile">;

/** What a session leaves to the one that takes its place: whom it has joined as, if it has, and the messages that its model has not answered, in their order. */
export interface Left {
  readonly member: Member | undefined;
  readonly messages: readonly PeerMessage[];
}

/** What sessions that a running pi replaces have left, each under the file of the session that takes its place, or under none where pi keeps no files; 0.5.0 and older left the member alone. */
export type LeftBySessions = Map<string | undefined, Left | Member>;

/** Keeps the member a session has joined as in pi's own file of that session, which the model never sees, and hands it on with the messages that wait. */
export class KeptMember {
  readonly #pi: Pick<ExtensionAPI, "appendEntry">;
  readonly #left: LeftBySessions;
  readonly #keyMark: string | undefined;

  constructor(pi: Pick<ExtensionAPI, "appendEntry">, { leftBySessions, environment }: Pick<Machine, "leftBySessions" | "environment">) {
    this.#pi = pi;
    this.#left = leftBySessions;
    this.#keyMark = markOfHandedKey(environment);
  }

  /** Gives what a session starts with: the messages left to it, and as its member its own, or else the one left to it, which is its own from then on, and none where that one joined by another key than the one at hand. */
  take(session: SessionRecord): Left {
    const left = this.#leftTo(session);
    this.#left.delete(session.getSessionFile());
    const own = memberOf(session);
    if (own === undefined && left?.member !== undefined) this.#append(left.member, session);
    const member = own ?? left?.member;
    return { member: this.#ofAnotherKey(member) === undefined ? member : undefined, messages: left?.messages ?? [] };
  }

  /** Gives the session's member where it joined by another key than the one at hand. */
  memberKeptForAnotherKey(session: SessionRecord): Member | undefined {
    return this.#ofAnotherKey(memberOf(session));
  }

  /** Leaves the member of a session that ends, with the messages that wait for its model, to the new one or the fork that takes its place, since pi saves no session without a message and loads the extension anew for the next, and to itself where a person loads or opens it again; a message goes on to another session once, and one that ends before it started leaves what was left to it. */
  leave({ reason, targetSessionFile }: Pick<SessionShutdownEvent, "reason" | "targetSessionFile">, session: SessionRecord, messages: readonly PeerMessage[]): void {
    const own = session.getSessionFile();
    const goesOn = reason === "reload" || (reason === "resume" && targetSessionFile === own);
    if (reason !== "new" && reason !== "fork" && !goesOn) return;
    const left = this.#leftTo(session) ?? { member: memberOf(session), messages: notHandedOn(messages, session) };
    this.#left.delete(own);
    if (!goesOn) this.#noteHandedOn(left.messages);
    this.#left.set(goesOn ? own : targetSessionFile, left);
  }

  /** Keeps what a call of `join` asked for, if the answer says that it joined: the name of the card, where the others may know the session by another and the call may have asked for that one, and the card's path, in whose absence the one kept with that name and key stays. */
  keep({ input, content }: Pick<ToolResultEvent, "input" | "content">, session: SessionRecord): void {
    const joined = joinedBy(content);
    if (joined === undefined) return;
    const { name: asked, card } = input as { name: string; card?: string | null };
    const name = NAME_OF_THE_CARD_IN_A_NOTE.exec(joined.note ?? "")?.[1] ?? asked;
    this.#append({ name, card: card ?? cardKeptWith({ name, keyMark: this.#keyMark }, session), keyMark: this.#keyMark }, session);
  }

  /** Gives what was left to a session and not taken yet. */
  #leftTo(session: SessionRecord): Left | undefined {
    const left = this.#left.get(session.getSessionFile());
    return left !== undefined && "name" in left ? { member: left, messages: [] } : left;
  }

  /** Gives the member where it joined by another key than the one at hand. */
  #ofAnotherKey(member: Member | undefined): Member | undefined {
    return member?.keyMark === this.#keyMark ? undefined : member;
  }

  /** Notes in the session that is left which messages went on. */
  #noteHandedOn(messages: readonly PeerMessage[]): void {
    if (messages.length === 0) return;
    this.#pi.appendEntry(HANDED_ON, { ids: messages.map(({ details }) => details.id) } satisfies HandedOnEntry["data"]);
  }

  /** Writes the member into pi's file of the session. */
  #append({ name, card, keyMark }: Member, session: SessionRecord): void {
    this.#pi.appendEntry(ENTRY_TYPE, { name, card, keyMark, session: session.getSessionId() } satisfies MemberEntry["data"]);
  }
}

/** Reads the last member the session itself has joined as, not one of a session it was forked from. */
function memberOf(session: SessionRecord): Member | undefined {
  const id = session.getSessionId();
  return session.getEntries().filter(isMember).findLast(({ data }) => data.session === id)?.data;
}

/** Gives those of the messages that the session has not handed on to another yet. */
function notHandedOn(messages: readonly PeerMessage[], session: SessionRecord): PeerMessage[] {
  const handedOn = new Set(session.getEntries().filter(isHandedOn).flatMap(({ data }) => data.ids));
  return messages.filter(({ details }) => !handedOn.has(details.id));
}

/** Gives the path of the card kept with a name and its key, or nothing where the session was last another member. */
function cardKeptWith({ name, keyMark }: Member, session: SessionRecord): string | undefined {
  const kept = memberOf(session);
  return kept?.name === name && kept.keyMark === keyMark ? kept.card : undefined;
}

/** Gives the mark by which the key in an environment is known again, or nothing where none was handed. */
function markOfHandedKey(environment: Machine["environment"]): string | undefined {
  const key = handedKey(environment);
  return key === undefined ? undefined : createHash("sha256").update(key).digest("hex");
}

/** Reads an answer of `join` that says that the session joined, giving nothing for a refusal and for a text that is no answer. */
function joinedBy([answer]: ToolResultEvent["content"]): Joined | undefined {
  try {
    const read = JSON.parse(answer?.type === "text" ? answer.text : "") as Joined | { readonly joined?: undefined };
    return read.joined === undefined ? undefined : read;
  } catch {
    return undefined;
  }
}

/** Tells whether an entry of the session is a kept member. */
function isMember(entry: SessionEntry): entry is MemberEntry {
  return entry.type === "custom" && entry.customType === ENTRY_TYPE;
}

/** Tells whether an entry of the session names messages that it handed on. */
function isHandedOn(entry: SessionEntry): entry is HandedOnEntry {
  return entry.type === "custom" && entry.customType === HANDED_ON;
}
