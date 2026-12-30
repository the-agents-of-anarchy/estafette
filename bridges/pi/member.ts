import { createHash } from "node:crypto";

import type { Machine } from "./machine.ts";
import { handedKey } from "./run-without-key.ts";

/** By what a member is told from every other: its name, and the mark of the key it joined by, if it was handed one. */
export interface Identity {
  readonly name: string;
  readonly keyMark: string | undefined;
}

/** What a session comes back as: the member it has joined as, with the path of the card that it named, if it named one. */
export interface Member extends Identity {
  readonly card?: string | undefined;
}

/** What a person's environment says of a session's member before it has joined. */
export type Handed = Pick<Identity, "keyMark">;

/** Reads what an environment hands over, less the secrets themselves. */
export function handedBy(environment: Machine["environment"]): Handed {
  return { keyMark: markOf(handedKey(environment)) };
}

/** Tells whether two stand for one member. */
export function isSameMember(one: Identity, other: Identity): boolean {
  return one.name === other.name && one.keyMark === other.keyMark;
}

/** Gives the mark by which a secret is known again and not found out. */
function markOf(secret: string | undefined): string | undefined {
  return secret === undefined ? undefined : createHash("sha256").update(secret).digest("hex");
}
