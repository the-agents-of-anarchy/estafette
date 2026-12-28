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
import { KEY_VARIABLE } from "./run-without-key.ts";

const ENTRY_TYPE = "estafette-name";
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

/** What `join` answers a session that joined: the name the others know it by, and a note where that is not its card's. */
interface Joined {
  readonly joined: string;
  readonly note?: string;
}

type SessionRecord = Pick<SessionManager, "getEntries" | "getSessionId" | "getSessionFile">;

/** The members left by sessions that a running pi replaces, each under the file of the session that takes its place, or under none where pi keeps no files. */
export type LeftMembers = Map<string | undefined, Member>;

/** Keeps the member a session has joined as in pi's own file of that session, which the model never sees. */
export class KeptMember {
  readonly #pi: Pick<ExtensionAPI, "appendEntry">;
  readonly #left: LeftMembers;
  readonly #keyMark: string | undefined;

  constructor(pi: Pick<ExtensionAPI, "appendEntry">, { leftMembers, environment }: Pick<Machine, "leftMembers" | "environment">) {
    this.#pi = pi;
    this.#left = leftMembers;
    this.#keyMark = markOfHandedKey(environment);
  }

  /** Gives the member a session starts as: the one left to it, which is its own from then on, or else its own, and none where that one joined by another key than the one at hand. */
  take(session: SessionRecord): Member | undefined {
    const left = this.#left.get(session.getSessionFile());
    this.#left.delete(session.getSessionFile());
    if (left !== undefined) this.#append(left, session);
    const member = left ?? memberOf(session);
    return this.#ofAnotherKey(member) === undefined ? member : undefined;
  }

  /** Gives the session's member where it joined by another key than the one at hand. */
  memberKeptForAnotherKey(session: SessionRecord): Member | undefined {
    return this.#ofAnotherKey(memberOf(session));
  }

  /** Leaves the member of a session that ends to the new one or the fork that takes its place, since pi saves no session without a message and loads the extension anew for the next. */
  leave({ reason, targetSessionFile }: Pick<SessionShutdownEvent, "reason" | "targetSessionFile">, session: SessionRecord): void {
    const member = memberOf(session);
    if (member !== undefined && (reason === "new" || reason === "fork")) this.#left.set(targetSessionFile, member);
  }

  /** Keeps what a call of `join` asked for, if the answer says that it joined: the name of the card, where the others may know the session by another and the call may have asked for that one, and the card's path, in whose absence the one kept with that name and key stays. */
  keep({ input, content }: Pick<ToolResultEvent, "input" | "content">, session: SessionRecord): void {
    const joined = joinedBy(content);
    if (joined === undefined) return;
    const { name: asked, card } = input as { name: string; card?: string | null };
    const name = NAME_OF_THE_CARD_IN_A_NOTE.exec(joined.note ?? "")?.[1] ?? asked;
    this.#append({ name, card: card ?? cardKeptWith({ name, keyMark: this.#keyMark }, session), keyMark: this.#keyMark }, session);
  }

  /** Gives the member where it joined by another key than the one at hand. */
  #ofAnotherKey(member: Member | undefined): Member | undefined {
    return member?.keyMark === this.#keyMark ? undefined : member;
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

/** Gives the path of the card kept with a name and its key, or nothing where the session was last another member. */
function cardKeptWith({ name, keyMark }: Member, session: SessionRecord): string | undefined {
  const kept = memberOf(session);
  return kept?.name === name && kept.keyMark === keyMark ? kept.card : undefined;
}

/** Gives the mark by which the key in an environment is known again, or nothing where none was handed. */
function markOfHandedKey({ [KEY_VARIABLE]: key = "" }: Machine["environment"]): string | undefined {
  const text = key.replace(/\s/g, "");
  return text === "" ? undefined : createHash("sha256").update(text).digest("hex");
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
