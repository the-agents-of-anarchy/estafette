import { isDeepStrictEqual } from "node:util";

import type {
  CustomEntry,
  ExtensionAPI,
  SessionEntry,
  SessionManager,
  SessionShutdownEvent,
  ToolCallEvent,
  ToolResultEvent,
} from "@earendil-works/pi-coding-agent";

import type { Machine } from "./machine.ts";
import { goesOnUnder, type Handed, handedBy, type Identity, isSameMember, type Member, variablesInto } from "./member.ts";
import type { PeerMessage } from "./message.ts";
import type { Joined } from "./watch.ts";
import type { Membership } from "./whose.ts";

const ENTRY_TYPE = "estafette-name";
/** The entry in a session that is left which names the messages handed on to another, so that the session, opened again, hands none of them on once more. */
const HANDED_ON = "estafette-messages-handed-on";

/** The entry that names whom messages were sent to which the session's server took before it said so, since pi keeps a message as it was shown. */
const SENT_TO = "estafette-messages-sent-to";

/** A member with the id of the session that is it, since pi copies a session's entries into one that is forked from it. */
interface MemberEntry extends CustomEntry {
  readonly data: Member & { readonly session: string };
}

/** The messages that a session has handed on, by their ids. */
interface HandedOnEntry extends CustomEntry {
  readonly data: { readonly ids: readonly string[] };
}

/** The messages that were sent to one member, by their ids. */
interface SentToEntry extends CustomEntry {
  readonly data: { readonly to: Identity; readonly ids: readonly string[] };
}

/** The card that the server was started with or a call of `join` has named, and that is not known to be linked or refused, with whether the server had joined by then, whose line says nothing new of such a call. */
interface CardAsked {
  readonly path: string;
  readonly hadJoined: boolean;
}

type SessionRecord = Pick<SessionManager, "getEntries" | "getSessionId" | "getSessionFile">;

/** What a session leaves to the one that takes its place: whom it has joined as, if it has, and the messages to that member which its model has not answered, in their order. */
export interface Left {
  readonly member: Member | undefined;
  readonly messages: readonly PeerMessage[];
}

/** What a session starts with: what was left to it, with the member it goes on as, and whether it had a name, which it may not go on under here. */
export interface Start extends Left {
  readonly hadAName: boolean;
}

/** What sessions that a running pi replaces have left, each under the file of the session that takes its place, or under none where pi keeps no files; 0.5.0 and older left the member alone. */
export type LeftBySessions = Map<string | undefined, Left | Member>;

/** Keeps the member a session has joined as in pi's own file of that session, which the model never sees, and hands it on with the messages that wait. */
export class KeptMember {
  readonly #pi: Pick<ExtensionAPI, "appendEntry">;
  readonly #left: LeftBySessions;
  readonly #handed: Handed;
  #cardAsked: CardAsked | undefined;
  /** As whom the session's own server has joined, while that is connected. */
  #joinedAs: Identity | undefined;
  #isInANetwork = false;
  /** The member that pi could not write into its file of the session yet. */
  #notWritten: Member | undefined;
  /** Whom messages were sent to, as far as pi could not write that into its file of the session yet. */
  #recipientsNotWritten: SentToEntry["data"][] = [];

  constructor(pi: Pick<ExtensionAPI, "appendEntry">, { leftBySessions, environment }: Pick<Machine, "leftBySessions" | "environment">) {
    this.#pi = pi;
    this.#left = leftBySessions;
    this.#handed = handedBy(environment);
  }

  /** Gives what a session starts with: the messages left to it, and as its member its own, or else the one left to it, which is its own from then on, and none where the person's environment has another key or another network than that one joined by. */
  take(session: SessionRecord): Start {
    const left = this.#leftTo(session);
    if (memberOf(session) === undefined && left?.member !== undefined) this.#write(left.member, session);
    this.#left.delete(session.getSessionFile());
    const kept = this.#memberOf(session);
    const member = kept !== undefined && goesOnUnder(this.#handed, kept) ? kept : undefined;
    this.#cardAsked = member?.card === undefined ? undefined : { path: member.card, hadJoined: false };
    this.#isInANetwork = member !== undefined;
    return { member, hadAName: kept !== undefined, messages: left?.messages ?? [] };
  }

  /** Gives the session's member where it joined by another key than the one at hand. */
  memberKeptForAnotherKey(session: SessionRecord): Member | undefined {
    const member = this.#memberOf(session);
    return member?.keyMark === this.#handed.keyMark ? undefined : member;
  }

  /** Whether the session is in a network by the last that was heard: that its server was started under its name, what that server said, or a call of `join` that was answered. */
  get isInANetwork(): boolean {
    return this.#isInANetwork;
  }

  /** Gives the variables that lead a member's server back into the network it joined in, where the person's environment names none. */
  variablesInto(member: Member | undefined): Record<string, string> {
    return member === undefined ? {} : variablesInto(member, this.#handed);
  }

  /** Gives by what the member is known again that the session's own server says it has joined as. */
  identityOf({ name, network }: Joined): Identity {
    return { ...this.#handed, name, network };
  }

  /** Leaves the member of a session that ends, with the messages to that member that wait for its model, to the new one or the fork that takes its place, since pi saves no session without a message and loads the extension anew for the next, and to itself where a person loads or opens it again; a message goes on to another session once, and one that ends before it started leaves what was left to it. */
  leave({ reason, targetSessionFile }: Pick<SessionShutdownEvent, "reason" | "targetSessionFile">, session: SessionRecord, messages: readonly PeerMessage[]): void {
    const own = session.getSessionFile();
    const goesOn = reason === "reload" || (reason === "resume" && targetSessionFile === own);
    if (reason !== "new" && reason !== "fork" && !goesOn) return;
    const left = this.#leftTo(session) ?? { member: this.#memberOf(session), messages: notHandedOn(this.#toTheMemberOf(session, messages), session) };
    this.#left.delete(own);
    this.#left.set(goesOn ? own : targetSessionFile, left);
    if (!goesOn) this.#noteHandedOn(left.messages);
  }

  /** Notes the card that a call of `join` names, before the server has the call. */
  hearCallOfJoin({ input }: Pick<ToolCallEvent, "input">): void {
    const path = (input as { readonly card?: string | null }).card ?? undefined;
    this.#cardAsked = path === undefined ? undefined : { path, hadJoined: this.#joinedAs !== undefined };
  }

  /** Keeps the card of a call of `join` that was answered, at once where the server is known to have joined and else at its next word, and forgets that of a call that was refused; of a call that was cut the server's word is still to come, and never comes where it had joined before, so that its card is not kept there. */
  hearAnswerOfJoin({ content }: Pick<ToolResultEvent, "content">, session: SessionRecord): void {
    const answer = answerIn(content);
    if (answer === "refused") this.#cardAsked = undefined;
    if (answer !== "joined") return;
    this.#isInANetwork = true;
    if (this.#joinedAs !== undefined) this.#keepWithTheCardAsked(this.#joinedAs, session);
    else if (this.#cardAsked !== undefined) this.#cardAsked = { ...this.#cardAsked, hadJoined: false };
  }

  /** Takes what the session's own server says of its place in a network, or that it is connected no more, and keeps whom it has joined as, at its first such word with the card that made it join. */
  hearOwnServer(membership: Membership | undefined, session: SessionRecord): void {
    if (membership !== undefined) this.#isInANetwork = membership.kind !== "not joined";
    const isNews = this.#joinedAs === undefined;
    this.#joinedAs = membership?.kind === "joined" ? this.identityOf(membership) : undefined;
    if (this.#joinedAs === undefined) return;
    if (isNews && this.#cardAsked?.hadJoined !== true) this.#keepWithTheCardAsked(this.#joinedAs, session);
    else this.#keep(this.#joinedAs, undefined, session);
  }

  /** Keeps whom messages were sent to that were shown without a word of it. */
  keepRecipient(ids: readonly string[], to: Identity): void {
    this.#recipientsNotWritten.push({ to, ids });
    this.#writeRecipients();
  }

  /** Writes once more what pi could not write into its file of the session. */
  writeAgain(session: SessionRecord): void {
    if (this.#notWritten !== undefined) this.#write(this.#notWritten, session);
    this.#writeRecipients();
  }

  /** Keeps a member with the card that was asked for last, which is asked for no more. */
  #keepWithTheCardAsked(identity: Identity, session: SessionRecord): void {
    const card = this.#cardAsked?.path;
    this.#cardAsked = undefined;
    this.#keep(identity, card, session);
  }

  /** Keeps a member with a card, in whose absence the one kept with that member stays. */
  #keep(identity: Identity, card: string | undefined, session: SessionRecord): void {
    const kept = this.#memberOf(session);
    const cardKept = kept !== undefined && isSameMember(kept, identity) ? kept.card : undefined;
    const member = { ...identity, card: card ?? cardKept };
    if (kept === undefined || !isDeepStrictEqual(keptOf(kept), keptOf(member))) this.#write(member, session);
  }

  /** Gives the last member the session itself has joined as, which pi may not have written yet. */
  #memberOf(session: SessionRecord): Member | undefined {
    return this.#notWritten ?? memberOf(session);
  }

  /** Gives what was left to a session and not taken yet. */
  #leftTo(session: SessionRecord): Left | undefined {
    const left = this.#left.get(session.getSessionFile());
    return left !== undefined && "name" in left ? { member: left, messages: [] } : left;
  }

  /** Gives those of the messages that go where the session's member goes, which is nowhere while the person's environment keeps the session from being that member. */
  #toTheMemberOf(session: SessionRecord, messages: readonly PeerMessage[]): PeerMessage[] {
    const member = this.#memberOf(session);
    const isItsOwn = (to: Identity) => member !== undefined && goesOnUnder(this.#handed, member) && isSameMember(to, member);
    return this.#withRecipients(session, messages).filter(({ details: { to } }) => to === undefined || isItsOwn(to));
  }

  /** Gives messages with whom they were sent to, where that was said only after they came too. */
  #withRecipients(session: SessionRecord, messages: readonly PeerMessage[]): PeerMessage[] {
    const written = session.getEntries().filter(isSentTo).map(({ data }) => data);
    const recipients = new Map([...written, ...this.#recipientsNotWritten].flatMap(({ to, ids }) => ids.map((id) => [id, to] as const)));
    return messages.map((message) => ({ ...message, details: { ...message.details, to: message.details.to ?? recipients.get(message.details.id) } }));
  }

  /** Notes in the session that is left which messages went on. */
  #noteHandedOn(messages: readonly PeerMessage[]): void {
    if (messages.length === 0) return;
    this.#pi.appendEntry(HANDED_ON, { ids: messages.map(({ details }) => details.id) } satisfies HandedOnEntry["data"]);
  }

  /** Writes a member into pi's file of the session, or holds it until the next try. */
  #write(member: Member, session: SessionRecord): void {
    const isWritten = this.#append(ENTRY_TYPE, { ...keptOf(member), session: session.getSessionId() } satisfies MemberEntry["data"]);
    this.#notWritten = isWritten ? undefined : member;
  }

  /** Writes whom messages were sent to into pi's file of the session, and holds what pi does not write until the next try. */
  #writeRecipients(): void {
    this.#recipientsNotWritten = this.#recipientsNotWritten.filter((sent) => !this.#append(SENT_TO, sent));
  }

  /** Appends an entry to pi's file of the session, and tells whether pi could write it, which it cannot on a full disk. */
  #append(type: string, data: object): boolean {
    try {
      this.#pi.appendEntry(type, data);
      return true;
    } catch {
      return false;
    }
  }
}

/** Reads the last member that pi's file of a session holds for it, not one of a session it was forked from. */
function memberOf(session: SessionRecord): Member | undefined {
  const id = session.getSessionId();
  return session.getEntries().filter(isMember).findLast(({ data }) => data.session === id)?.data;
}

/** Gives those of the messages that the session has not handed on to another yet. */
function notHandedOn(messages: readonly PeerMessage[], session: SessionRecord): PeerMessage[] {
  const handedOn = new Set(session.getEntries().filter(isHandedOn).flatMap(({ data }) => data.ids));
  return messages.filter(({ details }) => !handedOn.has(details.id));
}

/** Gives what pi's file keeps of a member, each field named though it holds nothing. */
function keptOf({ name, card, keyMark, network, invitationMark }: Member): Required<Member> {
  return { name, card, keyMark, network, invitationMark };
}

/** Tells what an answer of `join` says, or nothing where it is no answer of the server's, as of a call that was cut. */
function answerIn([answer]: ToolResultEvent["content"]): "joined" | "refused" | undefined {
  try {
    const read: unknown = JSON.parse(answer?.type === "text" ? answer.text : "");
    return typeof read === "object" && read !== null && "joined" in read ? "joined" : "refused";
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

/** Tells whether an entry of the session names whom messages were sent to. */
function isSentTo(entry: SessionEntry): entry is SentToEntry {
  return entry.type === "custom" && entry.customType === SENT_TO;
}
