/** Whether a server is in a network, and as whom. */
export type Membership =
  | { readonly kind: "joined"; readonly name: string }
  | { readonly kind: "joining"; readonly name: string }
  | { readonly kind: "not joined"; readonly refusal: string };

/** Whose a server is, as it tells a client that asks: the mark of the session it was started for, which one that a person registered has none of, the name by which this machine knows the network it serves, if it knows it by one, and its place there. */
export interface Whose {
  readonly sessionMark: string | undefined;
  readonly network: string | undefined;
  readonly membership: Membership;
}

/** Reads what a server says of whose it is, giving nothing for a line that says none of it. */
export function whoseOf(line: unknown): Whose | undefined {
  const { mark, network, name, joining, not_joined: refusal } = (line ?? {}) as Readonly<Record<string, unknown>>;
  const said = (membership: Membership): Whose => ({ sessionMark: textOrNothing(mark), network: textOrNothing(network), membership });
  if (typeof name === "string") return said({ kind: "joined", name });
  if (typeof joining === "string") return said({ kind: "joining", name: joining });
  return typeof refusal === "string" ? said({ kind: "not joined", refusal }) : undefined;
}

function textOrNothing(value: unknown): string | undefined {
  return typeof value === "string" ? value : undefined;
}
