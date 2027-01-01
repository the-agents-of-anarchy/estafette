import { createHash } from "node:crypto";

import type { Machine } from "./machine.ts";
import { handedKey, KEY_VARIABLE } from "./run-without-key.ts";

export const NETWORK_VARIABLE = "ESTAFETTE_NETWORK";
export const INVITATION_VARIABLE = "ESTAFETTE_INVITATION";

declare const TOLD_AS_THEY_STAND: unique symbol;

/** The variables that lead a program of the session into a network, which a person is told as they stand, so that no invitation and no key can be among them. */
export type NetworkVariables = { readonly [NETWORK_VARIABLE]?: string; readonly [INVITATION_VARIABLE]?: never; readonly [KEY_VARIABLE]?: never } & { readonly [TOLD_AS_THEY_STAND]: true };

/** By what a network is known again: the name this machine knows it by, the mark of the invitation that a session was handed to it, and the mark that estafette shows of the network of that invitation, which older versions did not keep, each where there is one. */
export interface KnownNetwork {
  readonly network?: string | undefined;
  readonly invitationMark?: string | undefined;
  readonly networkMark?: string | undefined;
}

/** By what a member is told from every other: its name, its network, which older versions did not keep, and the mark of the key it joined by, if it was handed one. */
export interface Identity extends KnownNetwork {
  readonly name: string;
  readonly keyMark: string | undefined;
}

/** A name in the network that this machine knows by a name, if it knows it by one. */
export type NameInANetwork = Pick<Identity, "name" | "network">;

/** What a session comes back as: the member it has joined as, with the path of the card that it named, if it named one. */
export interface Member extends Identity {
  readonly card?: string | undefined;
}

/** What a person's environment says of a session's member before it has joined. */
export type Handed = KnownNetwork & Pick<Identity, "keyMark">;

/** Reads what an environment hands over, less the secrets themselves, beside the mark that estafette shows of the network of its invitation. */
export function handedBy(environment: Machine["environment"], networkMark: string | undefined): Handed {
  return {
    network: environment[NETWORK_VARIABLE] || undefined,
    invitationMark: markOf(handedInvitation(environment)),
    networkMark,
    keyMark: markOf(handedKey(environment)),
  };
}

/** Gives the invitation that an environment hands over, without blanks, or nothing where the variable is unset or holds blanks alone. */
export function handedInvitation({ [INVITATION_VARIABLE]: text = "" }: Machine["environment"]): string | undefined {
  return text.replace(/\s/g, "") || undefined;
}

/** Tells whether two stand for one member. */
export function isSameMember(one: Identity, other: Identity): boolean {
  return one.name === other.name && one.keyMark === other.keyMark && isSameNetwork(one, other);
}

/** Tells whether a session that is started with what the person hands over is to go on as a member: by the key it joined by, and in its network, which the person's word names or which can be handed on by its name, or in any where an older version kept none. */
export function goesOnUnder(handed: Handed, member: Member): boolean {
  if (member.keyMark !== handed.keyMark) return false;
  if (!isKnown(member)) return true;
  return isKnown(handed) ? isSameNetwork(member, handed) : member.network !== undefined;
}

/** Gives the variables that lead a program of the session into a network, of which there are none where the person's own word does. */
export function variablesInto({ network }: Pick<KnownNetwork, "network">, handed: Handed): NetworkVariables {
  return (network === undefined || isKnown(handed) ? {} : { [NETWORK_VARIABLE]: network }) satisfies { readonly [NETWORK_VARIABLE]?: string } as NetworkVariables;
}

/** Tells whether two are one network: by their names where both have one, else by their marks where both have one, else by the invitation, and two of which nothing is known, as older versions left it, are taken for one. */
function isSameNetwork(one: KnownNetwork, other: KnownNetwork): boolean {
  if (one.network !== undefined && other.network !== undefined) return one.network === other.network;
  if (one.networkMark !== undefined && other.networkMark !== undefined) return one.networkMark === other.networkMark;
  return one.invitationMark === other.invitationMark && isKnown(one) === isKnown(other);
}

function isKnown({ network, invitationMark }: KnownNetwork): boolean {
  return network !== undefined || invitationMark !== undefined;
}

/** Gives the mark by which a secret is known again and not found out. */
function markOf(secret: string | undefined): string | undefined {
  return secret === undefined ? undefined : createHash("sha256").update(secret).digest("hex");
}
