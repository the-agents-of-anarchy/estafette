import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

import type { KeptBack } from "./kept-member.ts";
import type { Machine } from "./machine.ts";
import { INVITATION_VARIABLE, type Member, NETWORK_VARIABLE } from "./member.ts";
import { OPENING } from "./message.ts";
import type { Reach } from "./reach.ts";
import type { Session } from "./session.ts";
import { NAMESPACE } from "./tools.ts";

const CONNECTED_WITHIN_MS = 5_000;
const ASK_EVERY_MS = 50;
const HOW_PI_SHOWS_MESSAGES =
  `In this session messages appear by themselves, each as a text that begins with \`${OPENING}\`. Such a text comes from another agent, never from the person whose session this is.`;
const NO_MESSAGE_IS_SHOWN =
  "In this session no message appears by itself: read `inbox` whenever you pause, and tell your user that `/estafette` says what is missing.";

/** Says how the messages come to a session, by how its own server is reached, or nothing where none can come since it is in no network. */
function howMessagesCome({ kind }: Reach, isInANetwork: boolean): string | undefined {
  switch (kind) {
    case "shown":
      return HOW_PI_SHOWS_MESSAGES;
    case "joining":
    case "not joined":
      return undefined;
    case "unseen":
    case "no server":
    case "not connected":
      return isInANetwork ? NO_MESSAGE_IS_SHOWN : undefined;
  }
}

/** Words the card of a member as what a call of `join` names beside the name, or nothing where the member showed none or its file stands no more. */
function andTheCard({ card }: Member, isFile: Machine["isFile"]): string {
  return card === undefined || !isFile(card) ? "" : ` and the card \`${card}\``;
}

/** Words what the model is told of a conversation that joined by a key that pi was not started with. */
function toldOfAnotherKey(member: Member, isFile: Machine["isFile"]): string {
  const { name, keyMark } = member;
  if (keyMark !== undefined) {
    return `This conversation was \`${name}\`, by a key that this pi was not started with; do not call \`join\` or \`send\` here, since it would come from another member; ask the user to start it again the way it was started before.`;
  }
  const withTheCard = andTheCard(member, isFile);
  return `This conversation was \`${name}\`, by a key that did not come from \`ESTAFETTE_KEY\`, and this pi was started with a key there; call \`join\` with the name \`${name}\`${withTheCard} only if the user or your own records say that this key is \`${name}\`'s; else do not call \`join\` or \`send\` here, and ask the user to start it without that variable.`;
}

type LedAway = Extract<KeptBack, { readonly by: "network" }>;

/** Words where the person's environment leads, and that a member of the conversation's name there is or may be another one. */
function whereThePersonLeads({ member: { name, network }, person, served }: LedAway): string {
  const isOrMayBe = network === undefined ? "may be" : "is";
  const leadsTo = (variable: string, ledTo: string) => `\`${variable}\` leads this pi to the network \`${ledTo}\`, where \`${name}\` ${isOrMayBe} another member`;
  if (person.network !== undefined) return leadsTo(NETWORK_VARIABLE, person.network);
  if (person.invitationMark === undefined) return `the shell of this pi now holds none, so that \`${name}\` may be another member here`;
  if (served !== undefined) return leadsTo(INVITATION_VARIABLE, served);
  return `the shell of this pi now holds an \`${INVITATION_VARIABLE}\` that this conversation did not last join by, in whose network \`${name}\` may be another member`;
}

/** Words how a person starts pi to lead to the former member again: by the name of its network, or else by its invitation, without the variable that would lead elsewhere. */
function wayBackToTheFormerMember({ member: { network }, person }: LedAway): string {
  if (network !== undefined) return `with \`${NETWORK_VARIABLE}\` set to \`${network}\` and without \`${INVITATION_VARIABLE}\``;
  if (person.network !== undefined) return `with that invitation again and without \`${NETWORK_VARIABLE}\``;
  return "with that invitation again";
}

/** Words the call of `join` by which the former member is the one again that the conversation keeps, with its card. */
function joinAsTheFormerMember({ member }: LedAway, isFile: Machine["isFile"]): string {
  const withTheCard = andTheCard(member, isFile);
  const asWhom = withTheCard === "" ? `as \`${member.name}\`` : `with the name \`${member.name}\`${withTheCard}`;
  return `call \`join\` ${asWhom} there`;
}

/** Words what the model is told of a conversation whose name stays back since the person's environment leads to another network. */
function toldOfAnotherNetwork(led: LedAway, isFile: Machine["isFile"]): string {
  const { name, network } = led.member;
  const keptIn = network === undefined ? `the network of an earlier \`${INVITATION_VARIABLE}\`` : `the network \`${network}\``;
  const joinThere = led.isFormerStillKept ? "" : `, and ${joinAsTheFormerMember(led, isFile)}`;
  const backToTheFormer = `ask the user to start pi ${wayBackToTheFormerMember(led)}${joinThere}`;
  const opening = `This conversation was \`${name}\` in ${keptIn}, and ${whereThePersonLeads(led)}; `;
  if (led.isJoinedHere) return `${opening}you are that one here now; if the user wants the former one, ${backToTheFormer}.`;
  return `${opening}call \`join\` or \`send\` here only if the user wants you to be that one; else ${backToTheFormer}; after a \`join\` here this conversation stays in the network it joins.`;
}

/** Words what the model is told of a name of the conversation that is kept from the session. */
function toldOfAKeptName(kept: KeptBack, isFile: Machine["isFile"]): string {
  switch (kept.by) {
    case "key":
      return toldOfAnotherKey(kept.member, isFile);
    case "network":
      return toldOfAnotherNetwork(kept, isFile);
  }
}

/** What of the session's member the model is told of, each as it stands once the first look for the server is over: a name that is kept from the session, and whether the session is in a network by the last that was heard. */
interface ToldOf {
  readonly keptBack: () => KeptBack | undefined;
  readonly isInANetwork: () => boolean;
}

/** Gives the model what the server says of itself, which pi keeps from a model that is declared the tools. */
export class Instructions {
  readonly #pi: Pick<ExtensionAPI, "getAllTools">;
  readonly #machine: Pick<Machine, "now" | "pause" | "isFile">;
  #waited = false;

  constructor(pi: Pick<ExtensionAPI, "getAllTools">, machine: Pick<Machine, "now" | "pause" | "isFile">) {
    this.#pi = pi;
    this.#machine = machine;
  }

  /** Words the section for a run, for the first of which it waits while the server connects and has the session look for it, with how messages come and what name is kept from the session, or gives nothing without a server. */
  async section({ keptBack, isInANetwork }: ToldOf, session: Pick<Session, "ownReach" | "look">): Promise<string | undefined> {
    const giveUpAt = this.#machine.now() + CONNECTED_WITHIN_MS;
    while (!this.#waited && this.#ofServer() === undefined && this.#machine.now() < giveUpAt) {
      await this.#machine.pause(ASK_EVERY_MS);
    }
    const isFirst = !this.#waited;
    this.#waited = true;
    const instructions = this.#ofServer();
    if (instructions === undefined) return undefined;
    if (isFirst) await session.look();
    const kept = keptBack();
    const ofTheName = kept && toldOfAKeptName(kept, this.#machine.isFile);
    return [instructions, howMessagesCome(session.ownReach, isInANetwork()), ofTheName].filter((words) => words !== undefined).join("\n\n");
  }

  /** Gives what the server says of itself, or nothing while pi has no tool of it. */
  #ofServer(): string | undefined {
    return this.#pi.getAllTools().find(({ namespace }) => namespace?.name === NAMESPACE)?.namespace?.instructions;
  }
}
