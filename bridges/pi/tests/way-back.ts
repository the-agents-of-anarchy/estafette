import assert from "node:assert/strict";

/** What a person does who follows the way back that the model is told: the variables of the shell that starts pi, one that is to be left out as nothing, and what the agent is then to call `join` with, if it is to. */
export interface WayBack {
  readonly variables: Readonly<Record<string, string | undefined>>;
  readonly join: { readonly name: string; readonly card?: string } | undefined;
}

/** Reads what the agent is to call `join` with, by the name alone or with a card beside it. */
function joinToldIn(advice: string): WayBack["join"] {
  const [, name, nameBesideTheCard, card] = /and call `join` (?:as `([^`]+)`|with the name `([^`]+)` and the card `([^`]+)`) there/.exec(advice) ?? [];
  if (card !== undefined) return { name: nameBesideTheCard!, card };
  return name === undefined ? undefined : { name };
}

/** Reads the way back out of what the model is told, for a person who still holds the invitation of then, if there was one. */
export function wayBackToldIn(told: string, invitationOfThen: string | undefined): WayBack {
  const advice = /ask the user to start pi (.*?)(?:; |\.(?:\n|$))/.exec(told)?.[1];
  assert.ok(advice !== undefined, told);
  const leftOut = Array.from(advice.matchAll(/without `(ESTAFETTE_\w+)`/g), ([, variable]) => [variable!, undefined] as const);
  const set = Array.from(advice.matchAll(/`(ESTAFETTE_\w+)` set to `([^`]+)`/g), ([, variable, value]) => [variable!, value!] as const);
  const again = advice.includes("with that invitation again") ? [["ESTAFETTE_INVITATION", invitationOfThen] as const] : [];
  return { variables: Object.fromEntries([...leftOut, ...set, ...again]), join: joinToldIn(advice) };
}
