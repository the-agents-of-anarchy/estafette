/** Whether a server is in a network, as whom, and by which name this machine knows that network, if it knows it by one. */
export type Membership =
  | { readonly kind: "joined"; readonly name: string; readonly network: string | undefined }
  | { readonly kind: "joining"; readonly name: string }
  | { readonly kind: "not joined"; readonly refusal: string };

/** Whose a server is, as it tells a client that asks: the mark of the session it was started for, which one that a person registered has none of, and its place in a network. */
export interface Whose {
  readonly sessionMark: string | undefined;
  readonly membership: Membership;
}

/** Reads what a server says of whose it is, giving nothing for a line that says none of it. */
export function whoseOf(line: unknown): Whose | undefined {
  const { mark, network, name, joining, not_joined: refusal } = (line ?? {}) as Readonly<Record<string, unknown>>;
  const sessionMark = textOrNothing(mark);
  if (typeof name === "string") return { sessionMark, membership: { kind: "joined", name, network: textOrNothing(network) } };
  if (typeof joining === "string") return { sessionMark, membership: { kind: "joining", name: joining } };
  return typeof refusal === "string" ? { sessionMark, membership: { kind: "not joined", refusal } } : undefined;
}

function textOrNothing(value: unknown): string | undefined {
  return typeof value === "string" ? value : undefined;
}
