import assert from "node:assert/strict";

/** What a person does who follows the way back that the model is told: the variables of the shell that starts pi, one that is to be left out as nothing, and the name by which the agent is then to call `join`, if it is to. */
export interface WayBack {
  readonly variables: Readonly<Record<string, string | undefined>>;
  readonly joinAs: string | undefined;
}

/** Reads the way back out of what the model is told, for a person who still holds the invitation of then, if there was one. */
export function wayBackToldIn(told: string, invitationOfThen: string | undefined): WayBack {
  const advice = /ask the user to start pi ([^;.]*)/.exec(told)?.[1];
  assert.ok(advice !== undefined, told);
  const leftOut = Array.from(advice.matchAll(/without `(ESTAFETTE_\w+)`/g), ([, variable]) => [variable!, undefined] as const);
  const set = Array.from(advice.matchAll(/`(ESTAFETTE_\w+)` set to `([^`]+)`/g), ([, variable, value]) => [variable!, value!] as const);
  const again = advice.includes("with that invitation again") ? [["ESTAFETTE_INVITATION", invitationOfThen] as const] : [];
  return { variables: Object.fromEntries([...leftOut, ...set, ...again]), joinAs: /and call `join` as `([^`]+)` there/.exec(advice)?.[1] };
}
