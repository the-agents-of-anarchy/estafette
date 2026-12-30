import assert from "node:assert/strict";
import { readFile, writeFile } from "node:fs/promises";
import { test } from "node:test";

import { BEFORE_THE_DIGITS } from "./key-text.ts";
import { RealHome } from "./real-home.ts";
import { commandOf, STARTED_WITH_THE_KEEPER } from "./real-pi.ts";
import { TOLD_OF_ANOTHER_KEY, toldOfAConversationWithoutAHandedKey } from "./told-of-a-key.ts";

const JOIN = "mcp__estafette__join";
const PEERS = "mcp__estafette__peers";
const BEN_IS_HERE = /^{"you":"ben"[,}]/;
const REFUSED_AT_THE_START = /was started to join as/;

/** Tells whether the model's last request holds a sentence that no person wrote. */
function isTold({ model }: RealHome, sentence: string): boolean {
  return model.requests.at(-1)!.messages.some(({ role, text }) => role !== "user" && text.includes(sentence));
}

/** Tells whether the model's last request holds that the conversation was of another key, in either form. */
function isToldOfAnotherKey(home: RealHome): boolean {
  return isTold(home, "This conversation was `");
}

/** Has a member join in a new session of a pi, ends that pi, and gives the file of the session. */
async function joinAs(home: RealHome, name: string, asked: Record<string, unknown>): Promise<string> {
  const pi = home.startPi();
  assert.match(await pi.call(JOIN, { name, ...asked }), new RegExp(`^{"joined":"${name}"[,}]`));
  const file = await pi.sessionFile();
  await pi.end();
  return file;
}

/** Takes the conversation up, and wants its server to have been given no name and to have joined as nobody, and the model to be told a sentence. */
async function wantTakenUpAsNobody(home: RealHome, told: string): Promise<void> {
  const pi = home.startPi("--continue");

  const whoIsHere = await pi.call(PEERS, {});

  assert.match(whoIsHere, /not_joined/);
  assert.doesNotMatch(whoIsHere, REFUSED_AT_THE_START);
  assert.match(await commandOf(await pi.server()), new RegExp(`${STARTED_WITH_THE_KEEPER}$`));
  assert.ok(isTold(home, told), `the model was not told: ${told}`);
}

test("ben's conversation by his card file, taken up in a pi with anna's key, joins as nobody", async (t) => {
  const home = await RealHome.of(t);
  await joinAs(home, "ben", { new: true });
  const annasKey = (await home.estafette("make-key")).trim();

  await wantTakenUpAsNobody(home.withVariables({ ESTAFETTE_KEY: annasKey }), toldOfAConversationWithoutAHandedKey("ben"));
});

test("anna's conversation by her card file, taken up in a pi with her key, is hers again by name and card once she joins as told", async (t) => {
  const home = await RealHome.of(t);
  const card = `${home.path}/anna.card.md`;
  await writeFile(card, "# anna\n");
  await joinAs(home, "anna", { new: true, card });
  const digits = (await readFile(`${home.path}/.local/share/estafette/cards/local/anna.key`, "utf8")).trim();
  const withHerKey = home.withVariables({ ESTAFETTE_KEY: BEFORE_THE_DIGITS + digits });
  const resumed = withHerKey.startPi("--continue");
  assert.match(await resumed.call(PEERS, {}), /not_joined/);
  assert.ok(isTold(home, toldOfAConversationWithoutAHandedKey("anna", card)), "the model was not told how to join as anna");

  assert.match(await resumed.call(JOIN, { name: "anna", card }), /^{"joined":"anna"[,}]/);
  await resumed.end();
  const again = withHerKey.startPi("--continue");

  assert.match(await again.call(PEERS, {}), /^{"you":"anna"[,}]/);
  assert.match(await commandOf(await again.server()), new RegExp(`${STARTED_WITH_THE_KEEPER} --name anna --card ${card}$`));
  assert.ok(!isToldOfAnotherKey(home), "the model was told that the conversation was of another key");
});

test("ben's conversation by a handed key, taken up in a pi without it, joins as nobody", async (t) => {
  const home = await RealHome.of(t);
  const bensKey = (await home.estafette("make-key")).trim();
  await joinAs(home.withVariables({ ESTAFETTE_KEY: bensKey }), "ben", {});

  await wantTakenUpAsNobody(home, TOLD_OF_ANOTHER_KEY);
});

test("ben's conversation by a handed key, taken up in a pi with that key, has his name and his card back", async (t) => {
  const home = await RealHome.of(t);
  const withBensKey = home.withVariables({ ESTAFETTE_KEY: (await home.estafette("make-key")).trim() });
  const card = `${home.path}/ben.card.md`;
  await writeFile(card, "# ben\n");
  await joinAs(withBensKey, "ben", { card });
  const pi = withBensKey.startPi("--continue");

  assert.match(await pi.call(PEERS, {}), BEN_IS_HERE);
  assert.match(await commandOf(await pi.server()), new RegExp(`${STARTED_WITH_THE_KEEPER} --name ben --card ${card}$`));
  assert.ok(!isToldOfAnotherKey(home), "the model was told that the conversation was of another key");
});

test("a name that pi's extension of 0.4.0 kept, taken up without a handed key, comes back", async (t) => {
  const home = await RealHome.of(t);
  const file = await joinAs(home, "ben", { new: true });
  const asOlderVersionsKeptIt = (await readFile(file, "utf8")).replace(',"network":"local"}', "}");
  assert.match(asOlderVersionsKeptIt, /"type":"custom","customType":"estafette-name","data":{"name":"ben","session":"[^"]+"}/);
  await writeFile(file, asOlderVersionsKeptIt);
  const pi = home.startPi("--continue");

  assert.match(await pi.call(PEERS, {}), BEN_IS_HERE);
  assert.match(await commandOf(await pi.server()), new RegExp(`${STARTED_WITH_THE_KEEPER} --name ben$`));
});
