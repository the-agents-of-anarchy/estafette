import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { copyFile, readFile } from "node:fs/promises";
import { test, type TestContext } from "node:test";

import type { Machine } from "../machine.ts";
import { undefinedAt, until, within } from "./bounded.ts";
import { Scene } from "./scene.ts";
import { EVENT_WITHIN_MS } from "./stand-in-pi.ts";

/** Invitations as the stand-in for estafette reads them, a network's secret before its hosts: the one that ben joined by, the one printed anew once that network's host had changed, and one to another network. */
const LINE = "secret-of-the-first-network@relay-one";
const LINE_ANEW = "secret-of-the-first-network@relay-two";
const LINE_TO_ANOTHER_NETWORK = "secret-of-the-second-network@relay-one";
const PARTS_OF_THE_LINES = ["secret-of-the-first-network", "relay-one", "relay-two"];

const digestOf = (text: string) => createHash("sha256").update(text).digest("hex");
/** The mark that the stand-in for estafette shows of the network of the first two. */
const MARK = digestOf("secret-of-the-first-network").slice(0, 32);

const BENS_CARD = `${import.meta.dirname}/ben.card.md`;
const AS_BEN = ["--name", "ben", "--card", BENS_CARD];
const MAY_LEAD_TO_ANOTHER_NETWORK = "the shell of this pi now holds an `ESTAFETTE_INVITATION` that may lead to another network, where `ben` may be another member";

/** What the session's server is started with of a member, and into which network by its name. */
function startedWith({ pi }: Scene): { readonly member: readonly string[]; readonly network: string | undefined } {
  const server = pi.mcpServers.get("estafette");
  assert.ok(server !== undefined && "command" in server);
  const [, , , ...member] = server.args ?? [];
  return { member, network: pi.variablesOfTheServer["ESTAFETTE_NETWORK"] };
}

/** What the model reads in a run of whom the conversation was. */
async function toldOfTheName(scene: Scene): Promise<string | undefined> {
  return (await scene.pi.sectionsOfARun())["estafette"]?.split("\n").find((line) => line.startsWith("This conversation was"));
}

/** Every record of its member that the session keeps, the one written last at the end. */
function recordsOfTheMember({ pi }: Scene) {
  const entries = pi.kept as readonly { readonly customType?: string; readonly data?: { readonly networkMark?: unknown } }[];
  return entries.filter(({ customType }) => customType === "estafette-name");
}

/** The mark that the session keeps of its member's network, as it was written last. */
function markKept(scene: Scene): unknown {
  return recordsOfTheMember(scene).at(-1)?.data?.networkMark;
}

/** A machine in whose shell that invitation stands, with further variables. */
function invitedBy(t: TestContext, line: string, variables: Machine["environment"] = {}): Promise<Scene> {
  return Scene.of(t, { variables: { ESTAFETTE_INVITATION: line, ...variables } });
}

/** How often the program was asked for a mark, and whether with a member's key, or nothing where it never was. */
function marksAsked({ home }: Scene): Promise<string | undefined> {
  return readFile(`${home}/marks-asked`, "utf8").catch(undefinedAt("ENOENT"));
}

/** Keeps ben with his card in the session as the extension of 0.7.1 left him, who had joined by that invitation, in the network where that one knew its name. */
function keptBy071({ pi }: Scene, line: string, network?: string): void {
  pi.api.appendEntry("estafette-name", { name: "ben", card: BENS_CARD, network, invitationMark: digestOf(line), session: pi.id });
}

/** Ends the pi of the session and goes on with the session in one in whose shell that invitation stands. */
async function takeUpBeside(line: string, scene: Scene): Promise<void> {
  await scene.pi.unload("quit");
  scene.hands({ ESTAFETTE_INVITATION: line });
  await scene.startSession("resume");
}

for (const network of [undefined, "team"]) {
  const inTheNetwork = network === undefined ? "without a name" : `named ${network}`;

  test(`a new line, point 1: beside another line of its network, ${inTheNetwork}, a session gets its name and its card, and the model hears of no other network`, async (t) => {
    const scene = await invitedBy(t, LINE, { STAND_IN_NETWORK_OF_THE_INVITATION: network });
    await scene.startSession();
    await scene.joins({ name: "ben", card: BENS_CARD });

    await takeUpBeside(LINE_ANEW, scene);

    assert.deepEqual(startedWith(scene), { member: AS_BEN, network: undefined });
    assert.equal(await toldOfTheName(scene), undefined);
    await scene.connectServer();
    assert.equal(await toldOfTheName(scene), undefined);
  });

  test(`a new line, point 3: a session that 0.7.1 kept in its network, ${inTheNetwork}, gets a mark beside its own line and comes back with its card beside a new one`, async (t) => {
    const scene = await invitedBy(t, LINE, { STAND_IN_NETWORK_OF_THE_INVITATION: network });
    keptBy071(scene, LINE, network);
    await scene.startSession();
    assert.deepEqual(startedWith(scene), { member: AS_BEN, network: undefined });
    await scene.connectServer();
    assert.equal(markKept(scene), MARK);

    await takeUpBeside(LINE_ANEW, scene);

    assert.deepEqual(startedWith(scene), { member: AS_BEN, network: undefined });
  });
}

test("a new line, point 2: beside a line of another network a session is nobody, and the model is told so as before", async (t) => {
  const scene = await invitedBy(t, LINE);
  await scene.startSession();
  await scene.joins({ name: "ben", card: BENS_CARD });

  await takeUpBeside(LINE_TO_ANOTHER_NETWORK, scene);

  assert.deepEqual(startedWith(scene), { member: [], network: undefined });
  assert.ok((await toldOfTheName(scene))?.includes(MAY_LEAD_TO_ANOTHER_NETWORK));
});

test("a new line, point 4: a session that 0.7.1 kept is nobody at once beside a new line, and the model is told so as before", async (t) => {
  const scene = await invitedBy(t, LINE_ANEW);
  keptBy071(scene, LINE);

  await scene.startSession();

  assert.deepEqual(startedWith(scene), { member: [], network: undefined });
  assert.ok((await toldOfTheName(scene))?.includes(MAY_LEAD_TO_ANOTHER_NETWORK));
});

for (const [atHand, line, comesBack] of [
  ["its own line", LINE, true],
  ["a new line of its network", LINE_ANEW, false],
  ["a line of another network", LINE_TO_ANOTHER_NETWORK, false],
] as const) {
  for (const keptBy of ["0.7.1", "this extension"] as const) {
    test(`a new line, point 5: beside a program without the command a session that ${keptBy} kept ${comesBack ? "comes back" : "is nobody"} beside ${atHand}`, async (t) => {
      const scene = await invitedBy(t, LINE, { STAND_IN_SHOWS_A_MARK: "never" });
      if (keptBy === "0.7.1") keptBy071(scene, LINE);
      await scene.startSession();
      if (keptBy === "this extension") await scene.joins({ name: "ben", card: BENS_CARD });

      await takeUpBeside(line, scene);

      assert.deepEqual(startedWith(scene), { member: comesBack ? AS_BEN : [], network: undefined });
      assert.equal((await toldOfTheName(scene))?.includes(MAY_LEAD_TO_ANOTHER_NETWORK) ?? false, !comesBack);
    });
  }
}

for (const [meanwhile, goesOn] of [
  ["goes on", async () => {}],
  ["is left for a new one", (scene: Scene) => scene.replaceSession("new")],
] as const) {
  test(`a new line, point 8: a kept mark outlasts a program that shows none beside its line, and the session that ${meanwhile} comes back beside a new line with its later card`, async (t) => {
    const scene = await invitedBy(t, LINE);
    const laterCard = `${scene.home}/ben-later.card.md`;
    await copyFile(BENS_CARD, laterCard);
    await scene.startSession();
    await scene.joins({ name: "ben", card: BENS_CARD });

    scene.hands({ STAND_IN_SHOWS_A_MARK: "never" });
    await takeUpBeside(LINE, scene);
    assert.deepEqual(startedWith(scene), { member: AS_BEN, network: undefined });
    await scene.joins({ name: "ben", card: laterCard });
    await goesOn(scene);
    assert.equal(markKept(scene), MARK);
    scene.hands({ STAND_IN_SHOWS_A_MARK: undefined });
    await takeUpBeside(LINE_ANEW, scene);

    assert.deepEqual(startedWith(scene), { member: ["--name", "ben", "--card", laterCard], network: undefined });
  });
}

test("a new line, point 9: a session that 0.7.1 kept gets a mark beside its own line before its server has joined, and comes back with its card beside a new one", async (t) => {
  const scene = await invitedBy(t, LINE);
  keptBy071(scene, LINE);

  await scene.startSession();
  assert.equal(markKept(scene), MARK);
  await takeUpBeside(LINE_ANEW, scene);

  assert.deepEqual(startedWith(scene), { member: AS_BEN, network: undefined });
});

test("a new line, decision 4: a start by another key leaves the record of a session that 0.7.1 kept as it was, without a mark", async (t) => {
  const scene = await invitedBy(t, LINE, { ESTAFETTE_KEY: "another-key-handed-to-pi" });
  keptBy071(scene, LINE);
  const asItWas = recordsOfTheMember(scene);

  await scene.startSession();

  assert.deepEqual(recordsOfTheMember(scene), asItWas);
});

test("a new line, decision 3: beside a line of another network a session gets neither its name nor its card from a program that shows no mark any more", async (t) => {
  const scene = await invitedBy(t, LINE);
  await scene.startSession();
  await scene.joins({ name: "ben", card: BENS_CARD });

  scene.hands({ STAND_IN_SHOWS_A_MARK: "never" });
  await takeUpBeside(LINE_TO_ANOTHER_NETWORK, scene);

  assert.deepEqual(startedWith(scene), { member: [], network: undefined });
});

test("a new line, point 6: pi's file of a session holds no part of an invitation, and the mark stands in the record of the member alone", async (t) => {
  const scene = await invitedBy(t, LINE);
  await scene.startSession();
  await scene.joins({ name: "ben", card: BENS_CARD });
  await takeUpBeside(LINE_ANEW, scene);
  await scene.connectServer();
  await scene.pi.type("estafette");

  const { kept, mcpServers, variablesOfTheServer, requests, notices } = scene.pi;
  const told = JSON.stringify([[...mcpServers], variablesOfTheServer, await scene.pi.sectionsOfARun(), requests, notices]);

  assert.deepEqual(PARTS_OF_THE_LINES.filter((part) => JSON.stringify(kept).includes(part)), []);
  assert.ok(!told.includes(MARK));
  const holdingTheMark = kept.filter((entry) => JSON.stringify(entry).includes(MARK));
  assert.deepEqual(holdingTheMark.map((entry) => "customType" in entry && entry.customType), ["estafette-name", "estafette-name"]);
});

for (const [beside, invitation, asked] of [
  ["an invitation once as pi loads the extension, without the member's key", LINE, "asked\n"],
  ["no invitation never", undefined, undefined],
  ["an invitation of blanks never", " \n", undefined],
] as const) {
  test(`a new line, decision 6: the program is asked for a mark beside ${beside}`, async (t) => {
    const scene = await Scene.of(t, { variables: { ESTAFETTE_INVITATION: invitation, ESTAFETTE_KEY: "the-key-handed-to-pi" } });

    await scene.startSession();
    await scene.joins({ name: "ben" });

    assert.equal(await marksAsked(scene), asked);
  });
}

test("a new line, decision 6: a program that is late with the mark holds up no start beyond its time, and is taken to know none", async (t) => {
  const scene = await invitedBy(t, LINE, { STAND_IN_SHOWS_A_MARK: "late" });
  keptBy071(scene, LINE);

  const started = scene.startSession();
  await until(EVENT_WITHIN_MS, "the program is asked for the mark", () => marksAsked(scene));
  scene.runOutOfPatience();
  await within(EVENT_WITHIN_MS, "the session starts once the time of the program is over", () => started);

  assert.deepEqual(startedWith(scene), { member: AS_BEN, network: undefined });
});
