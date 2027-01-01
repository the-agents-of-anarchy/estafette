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
import { goesOnUnder, type Handed, handedBy, type Identity, isSameMember, type KnownNetwork, type Member, type NameInANetwork, type NetworkVariables, variablesInto } from "./member.ts";
import type { PeerMessage } from "./message.ts";
import type { Whose } from "./whose.ts";

const ENTRY_TYPE = "estafette-name";
/** The entry in a session that is left which names the messages handed on to another, so that the session, opened again, hands none of them on once more. */
const HANDED_ON = "estafette-messages-handed-on";

/** A member with the id of the session that is it, since pi copies a session's entries into one that is forked from it. */
interface MemberEntry extends CustomEntry {
  readonly data: Member & { readonly session: string };
}

/** The messages that a session has handed on, by their ids. */
interface HandedOnEntry extends CustomEntry {
  readonly data: { readonly ids: readonly string[] };
}

/** The card that the server was started with or a call of `join` has named and that is not known to be linked or refused, and whose next word that it has joined keeps it. */
interface CardAsked {
  readonly path: string;
  readonly keptAtTheWordOf: "any server" | "the server asked" | "none";
}

/** The name that a session joined under last, and whether it is what its own server says while connected, or else what a call of `join` was answered or a server said before. */
interface JoinedUnder {
  readonly name: string;
  readonly isSaidNow: boolean;
}

type SessionRecord = Pick<SessionManager, "getEntries" | "getSessionId" | "getSessionFile">;

/** A name of the conversation that is kept from the session: by another key, or since the person's environment leads to another network, with what that environment says, the network that the server serves, whether the session has joined under the name here and whether the former member is still the one that is kept. */
export type KeptBack =
  | { readonly by: "key"; readonly member: Member }
  | { readonly by: "network"; readonly member: Member; readonly person: KnownNetwork; readonly served: string | undefined; readonly isJoinedHere: boolean; readonly isFormerStillKept: boolean };

/** What a session leaves to the one that takes its place, or to itself where it goes on: whom it has joined as, if it has, and the messages that go on and that its model has not answered, in their order. */
export interface Left {
  readonly member: Member | undefined;
  readonly messages: readonly PeerMessage[];
}

/** What a session starts with: what was left to it, with the member it goes on as, the variables that lead its server into that member's network, and whether it had a name, which it may not go on under here. */
export interface Start extends Left {
  readonly variables: NetworkVariables;
  readonly hadAName: boolean;
}

/** What sessions that a running pi replaces have left, each under the file of the session that takes its place, or under none where pi keeps no files; 0.5.0 and older left the member alone. */
export type LeftBySessions = Map<string | undefined, Left | Member>;

/** Keeps the member a session has joined as in pi's own file of that session, which the model never sees, and hands it on with the messages that wait. */
export class KeptMember {
  readonly #pi: Pick<ExtensionAPI, "appendEntry">;
  readonly #left: LeftBySessions;
  /** What the person's environment says, with the mark of its network where the program shows it or the session has kept it beside the invitation at hand. */
  #handed: Handed;
  #cardAsked: CardAsked | undefined;
  /** The member that the session could not go on as at its start, since the person's environment leads to another network. */
  #ledAway: Member | undefined;
  #isInANetwork = false;
  #joinedUnder: JoinedUnder | undefined;
  /** The name of the network that the session's own server named last, which stands after that server has gone. */
  #networkServed: string | undefined;
  /** What the session's server was handed at its start to lead it to a network. */
  #serverStartedWith: NetworkVariables;
  /** The member that pi could not write into its file of the session yet. */
  #notWritten: Member | undefined;

  constructor(pi: Pick<ExtensionAPI, "appendEntry">, { leftBySessions, environment }: Pick<Machine, "leftBySessions" | "environment">, networkMark: string | undefined) {
    this.#pi = pi;
    this.#left = leftBySessions;
    this.#handed = handedBy(environment, networkMark);
    this.#serverStartedWith = variablesInto({}, this.#handed);
  }

  /** Gives what a session starts with: the messages left to it, and as its member its own, or else the one left to it, which is its own from then on, and none where the person's environment has another key or another network than that one joined by. */
  take(session: SessionRecord): Start {
    const left = this.#leftTo(session);
    if (memberOf(session) === undefined && left?.member !== undefined) this.#write(left.member, session);
    this.#left.delete(session.getSessionFile());
    this.#shareTheMarkOfTheInvitationAtHand(session);
    const kept = this.#memberOf(session);
    const member = kept !== undefined && goesOnUnder(this.#handed, kept) ? kept : undefined;
    this.#ledAway = member === undefined && kept?.keyMark === this.#handed.keyMark ? kept : undefined;
    this.#cardAsked = member?.card === undefined ? undefined : { path: member.card, keptAtTheWordOf: "any server" };
    this.#isInANetwork = member !== undefined;
    this.#serverStartedWith = variablesInto({ network: member?.network }, this.#handed);
    return { member, variables: this.#serverStartedWith, hadAName: kept !== undefined, messages: left?.messages ?? [] };
  }

  /** Gives the name of the conversation that is kept from the session, and by what, or nothing, as once the conversation has joined under another name. */
  keptBack(session: SessionRecord): KeptBack | undefined {
    const now = this.#memberOf(session);
    if (now !== undefined && now.keyMark !== this.#handed.keyMark) return this.#joinedUnder === undefined ? { by: "key", member: now } : undefined;
    const member = this.#ledAway;
    const served = this.#networkServed;
    if (member === undefined || now === undefined) return undefined;
    if (member.network !== undefined && served === member.network) return undefined;
    if (isSameMember(now, member) && goesOnUnder(this.#handed, now)) return undefined;
    if (this.#joinedUnder !== undefined && this.#joinedUnder.name !== member.name) return undefined;
    return { by: "network", member, person: this.#handed, served, isJoinedHere: this.#isInANetwork, isFormerStillKept: isSameMember(now, member) };
  }

  /** Whether the session is in a network by the last that was heard: that its server was started under its name, what that server said, or a call of `join` that was answered. */
  get isInANetwork(): boolean {
    return this.#isInANetwork;
  }

  /** Gives the variables that lead a program of the session into the network that its server named last, where the person's environment names none, or, where it named none, those that the server was started with. */
  variablesIntoTheServersNetwork(): NetworkVariables {
    return this.#networkServed === undefined ? this.#serverStartedWith : variablesInto({ network: this.#networkServed }, this.#handed);
  }

  /** Gives by what the member is known again that the session's own server names. */
  identityOf({ name, network }: NameInANetwork): Identity {
    return { ...this.#handed, name, network };
  }

  /** Leaves the member of a session that ends to the new one or the fork that takes its place, with the messages to that member that wait for its model, since pi saves no session without a message and loads the extension anew for the next, and to itself, with all that wait, where a person loads or opens it again; a message goes on to another session once, and one that ends before it started leaves what was left to it. */
  leave({ reason, targetSessionFile }: Pick<SessionShutdownEvent, "reason" | "targetSessionFile">, session: SessionRecord, messages: readonly PeerMessage[]): void {
    const own = session.getSessionFile();
    const goesOn = reason === "reload" || (reason === "resume" && targetSessionFile === own);
    if (reason !== "new" && reason !== "fork" && !goesOn) return;
    const left = this.#leftTo(session) ?? { member: this.#memberOf(session), messages: notHandedOn(goesOn ? messages : this.#toTheMemberOf(session, messages), session) };
    this.#left.delete(own);
    this.#left.set(goesOn ? own : targetSessionFile, left);
    if (!goesOn) this.#noteHandedOn(left.messages);
  }

  /** Notes the card that a call of `join` names, before the server has the call. */
  hearCallOfJoin({ input }: Pick<ToolCallEvent, "input">): void {
    const path = (input as { readonly card?: string | null }).card ?? undefined;
    this.#cardAsked = path === undefined ? undefined : { path, keptAtTheWordOf: this.#joinedUnder?.isSaidNow === true ? "none" : "the server asked" };
  }

  /** Keeps the card of a call of `join` that was answered, at once where the server is known to have joined and else at its next word, and forgets that of a call that was refused; of a call that was cut the server's word is still to come, and never comes where it had joined before or is gone since, so that its card is not kept there. */
  hearAnswerOfJoin({ content, input }: Pick<ToolResultEvent, "content" | "input">, session: SessionRecord): void {
    const answer = answerIn(content);
    if (answer === "refused") this.#cardAsked = undefined;
    if (answer !== "joined") return;
    this.#isInANetwork = true;
    if (this.#joinedUnder?.isSaidNow === true) {
      this.#keepWithTheCardAsked(this.identityOf({ name: this.#joinedUnder.name, network: this.#networkServed }), session);
      return;
    }
    this.#joinedUnder = { name: (input as { readonly name: string }).name, isSaidNow: false };
    if (this.#cardAsked !== undefined) this.#cardAsked = { ...this.#cardAsked, keptAtTheWordOf: "any server" };
  }

  /** Takes what the session's own server says of its place in a network, or that it is connected no more, and keeps whom it has joined as, at its first such word with the card that made it join. */
  hearOwnServer(whose: Whose | undefined, session: SessionRecord): void {
    if (whose === undefined && this.#cardAsked?.keptAtTheWordOf === "the server asked") this.#cardAsked = { ...this.#cardAsked, keptAtTheWordOf: "none" };
    if (whose !== undefined) {
      this.#networkServed = whose.network;
      this.#isInANetwork = whose.membership.kind !== "not joined";
    }
    if (whose?.membership.kind !== "joined") {
      this.#joinedUnder &&= { ...this.#joinedUnder, isSaidNow: false };
      return;
    }
    const isNews = this.#joinedUnder?.isSaidNow !== true;
    this.#joinedUnder = { name: whose.membership.name, isSaidNow: true };
    const joinedAs = this.identityOf({ name: whose.membership.name, network: whose.network });
    if (isNews && this.#cardAsked?.keptAtTheWordOf !== "none") this.#keepWithTheCardAsked(joinedAs, session);
    else this.#keep(joinedAs, undefined, session);
  }

  /** Writes the member once more that pi could not write into its file of the session. */
  writeAgain(session: SessionRecord): void {
    if (this.#notWritten !== undefined) this.#write(this.#notWritten, session);
  }

  /** Gives the mark of the network that the invitation at hand leads to, which is one as long as the invitation is, to whichever lacks it: what was handed over, or the member kept beside that invitation. */
  #shareTheMarkOfTheInvitationAtHand(session: SessionRecord): void {
    const kept = this.#memberOf(session);
    if (kept?.invitationMark === undefined || kept.invitationMark !== this.#handed.invitationMark) return;
    const networkMark = this.#handed.networkMark ?? kept.networkMark;
    this.#handed = { ...this.#handed, networkMark };
    if (kept.networkMark === undefined && networkMark !== undefined && kept.keyMark === this.#handed.keyMark) this.#write({ ...kept, networkMark }, session);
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
    return messages.filter(({ details: { to } }) => to === undefined || isItsOwn(to));
  }

  /** Notes in the session that is left which messages went on. */
  #noteHandedOn(messages: readonly PeerMessage[]): void {
    if (messages.length === 0) return;
    this.#pi.appendEntry(HANDED_ON, { ids: messages.map(({ details }) => details.id) } satisfies HandedOnEntry["data"]);
  }

  /** Writes a member into pi's file of the session, or holds it until the next try where pi cannot, as on a full disk. */
  #write(member: Member, session: SessionRecord): void {
    this.#notWritten = member;
    try {
      this.#pi.appendEntry(ENTRY_TYPE, { ...keptOf(member), session: session.getSessionId() } satisfies MemberEntry["data"]);
      this.#notWritten = undefined;
    } catch {
      return;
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
function keptOf({ name, card, keyMark, network, invitationMark, networkMark }: Member): Required<Member> {
  return { name, card, keyMark, network, invitationMark, networkMark };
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
