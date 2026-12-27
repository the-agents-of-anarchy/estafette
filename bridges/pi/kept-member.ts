import type {
  CustomEntry,
  ExtensionAPI,
  SessionEntry,
  SessionManager,
  SessionShutdownEvent,
  ToolResultEvent,
} from "@earendil-works/pi-coding-agent";

const ENTRY_TYPE = "estafette-name";

/** What a session comes back as: the name it has joined under, with the path of the card it named, if it named one. */
export interface Member {
  readonly name: string;
  readonly card?: string | undefined;
}

/** A member with the id of the session that is it, since pi copies a session's entries into one that is forked from it. */
interface MemberEntry extends CustomEntry {
  readonly data: Member & { readonly session: string };
}

type SessionRecord = Pick<SessionManager, "getEntries" | "getSessionId" | "getSessionFile">;

/** The members left by sessions that a running pi replaces, each under the file of the session that takes its place, or under none where pi keeps no files. */
export type LeftMembers = Map<string | undefined, Member>;

/** Keeps the member a session has joined as in pi's own file of that session, which the model never sees. */
export class KeptMember {
  readonly #pi: Pick<ExtensionAPI, "appendEntry">;
  readonly #left: LeftMembers;

  constructor(pi: Pick<ExtensionAPI, "appendEntry">, left: LeftMembers) {
    this.#pi = pi;
    this.#left = left;
  }

  /** Gives the member a session starts as: the one left to it, which is its own from then on, or else its own. */
  take(session: SessionRecord): Member | undefined {
    const left = this.#left.get(session.getSessionFile());
    this.#left.delete(session.getSessionFile());
    if (left === undefined) return memberOf(session);
    this.#append(left, session);
    return left;
  }

  /** Leaves the member of a session that ends to the new one or the fork that takes its place, since pi saves no session without a message and loads the extension anew for the next. */
  leave({ reason, targetSessionFile }: Pick<SessionShutdownEvent, "reason" | "targetSessionFile">, session: SessionRecord): void {
    const member = memberOf(session);
    if (member !== undefined && (reason === "new" || reason === "fork")) this.#left.set(targetSessionFile, member);
  }

  /** Keeps what a call of `join` asked for, if the answer says that it joined: the name, where the others may know the session by another, and the card, in whose absence the one kept with that name stays. */
  keep({ input, content }: Pick<ToolResultEvent, "input" | "content">, session: SessionRecord): void {
    if (!saysJoined(content)) return;
    const { name, card } = input as { name: string; card?: string | null };
    this.#append({ name, card: card ?? cardKeptWith(name, session) }, session);
  }

  /** Writes the member into pi's file of the session. */
  #append({ name, card }: Member, session: SessionRecord): void {
    this.#pi.appendEntry(ENTRY_TYPE, { name, card, session: session.getSessionId() } satisfies MemberEntry["data"]);
  }
}

/** Reads the last member the session itself has joined as, not one of a session it was forked from. */
function memberOf(session: SessionRecord): Member | undefined {
  const id = session.getSessionId();
  return session.getEntries().filter(isMember).findLast(({ data }) => data.session === id)?.data;
}

/** Gives the path of the card kept with a name, or nothing where the session was last another member. */
function cardKeptWith(name: string, session: SessionRecord): string | undefined {
  const kept = memberOf(session);
  return kept?.name === name ? kept.card : undefined;
}

/** Tells whether an answer of `join` says that the session joined, which a refusal and a text that is no answer do not. */
function saysJoined([answer]: ToolResultEvent["content"]): boolean {
  try {
    return (JSON.parse(answer?.type === "text" ? answer.text : "") as { joined?: string }).joined !== undefined;
  } catch {
    return false;
  }
}

/** Tells whether an entry of the session is a kept member. */
function isMember(entry: SessionEntry): entry is MemberEntry {
  return entry.type === "custom" && entry.customType === ENTRY_TYPE;
}
