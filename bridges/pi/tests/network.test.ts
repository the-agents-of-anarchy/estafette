import assert from "node:assert/strict";
import { test, type TestContext } from "node:test";

import type { Machine } from "../machine.ts";
import { Scene } from "./scene.ts";
import { StandInPi } from "./stand-in-pi.ts";

const INVITATION = "the-invitation-to-team";

/** What the session's server is started with of a member and of a network. */
function startedWith({ pi }: Scene): { readonly member: readonly string[]; readonly network: string | undefined } {
  const server = pi.mcpServers.get("estafette");
  assert.ok(server !== undefined && "command" in server);
  const [, , , ...member] = server.args ?? [];
  return { member, network: pi.variablesOfTheServer["ESTAFETTE_NETWORK"] };
}

const BEN = ["--name", "ben"];

/** A session that has joined as ben, on a machine whose only network is `team`, in a pi started with these variables. */
async function benOfTeam(t: TestContext, variables: Machine["environment"] = {}): Promise<Scene> {
  const scene = await Scene.of(t, { variables: { STAND_IN_ONLY_NETWORK: "team", ...variables } });
  await scene.startSession();
  await scene.joins({ name: "ben" });
  return scene;
}

/** Ends the pi of the session and goes on with the session in one started with these variables beside. */
async function takeUpWith(scene: Scene, variables: Machine["environment"]): Promise<void> {
  await scene.pi.unload("quit");
  scene.hands(variables);
  await scene.startSession("resume");
}

for (const [way, comeBack] of [
  ["/reload", (scene: Scene) => scene.reload()],
  ["/new", (scene: Scene) => scene.replaceSession("new")],
  ["/fork", (scene: Scene) => scene.replaceSession("fork", new StandInPi({ copiedFrom: scene.pi }))],
  [
    "/resume",
    async (scene: Scene) => {
      const left = scene.pi;
      await scene.replaceSession("resume");
      await scene.replaceSession("resume", left);
    },
  ],
  ["an end of pi", (scene: Scene) => takeUpWith(scene, {})],
] as const) {
  test(`ben comes back over ${way} in the network he joined in, whatever network stands beside it by then`, async (t) => {
    const scene = await benOfTeam(t);
    scene.hands({ STAND_IN_ONLY_NETWORK: undefined });

    await comeBack(scene);

    assert.deepEqual(startedWith(scene), { member: BEN, network: "team" });
  });
}

for (const [what, before, after, started] of [
  ["the network that ben joined in keeps his name", {}, { ESTAFETTE_NETWORK: "team" }, { member: BEN, network: undefined }],
  ["another network goes first, without his name", {}, { ESTAFETTE_NETWORK: "local" }, { member: [], network: undefined }],
  ["an invitation goes first, without his name", {}, { ESTAFETTE_INVITATION: INVITATION }, { member: [], network: undefined }],
  ["the invitation that ben joined by keeps his name", { ESTAFETTE_INVITATION: INVITATION }, { ESTAFETTE_INVITATION: ` ${INVITATION}\n` }, { member: BEN, network: undefined }],
  ["another invitation goes first, without his name", { ESTAFETTE_INVITATION: INVITATION }, { ESTAFETTE_INVITATION: "another" }, { member: [], network: undefined }],
  ["no word at all leaves his name out where he joined by an invitation alone, since it could lead him into another network", { ESTAFETTE_INVITATION: INVITATION }, { ESTAFETTE_INVITATION: undefined }, { member: [], network: undefined }],
  ["an empty network and an invitation of blanks are no word", {}, { ESTAFETTE_NETWORK: "", ESTAFETTE_INVITATION: " \n" }, { member: BEN, network: "team" }],
] as const) {
  test(`what the person's environment says of a network: ${what}`, async (t) => {
    const scene = await benOfTeam(t, before);

    await takeUpWith(scene, after);

    assert.deepEqual(startedWith(scene), started);
    assert.ok(!JSON.stringify(scene.pi.kept).includes(INVITATION));
  });
}

test("where the person names another network, the messages to ben stay with his session and wake nobody", async (t) => {
  const scene = await benOfTeam(t);
  await scene.pi.prompt("build it");
  scene.joinedBy.deliver("anna", "for ben of team");
  await scene.taken(scene.joinedBy);
  await scene.pi.escape();
  await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });

  await scene.replaceSession("new");
  await scene.look();

  assert.deepEqual(scene.bodies(), []);
  assert.equal(scene.pi.requests.length, 0);
});

test("a message to ben of one network does not go on with a ben who has joined in another since", async (t) => {
  const scene = await benOfTeam(t);
  await scene.pi.prompt("build it");
  scene.joinedBy.deliver("anna", "for ben of team");
  await scene.taken(scene.joinedBy);
  await scene.pi.escape();
  scene.pi.goBackBeforeTheLastPrompt();
  await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });
  await scene.joins({ name: "ben" });
  scene.pi.goOnFrom("for ben of team");

  await scene.replaceSession("new");

  assert.deepEqual(scene.bodies(), []);
  assert.deepEqual(startedWith(scene), { member: BEN, network: undefined });
});

const JOIN_FIRST = "Join first, with the name you were given.";
const IN_NO_NETWORK = `No message from other agents can come: this session is in no network. ${JOIN_FIRST}`;
const LONGER_THAN_A_START_MS = 10_001;
const BENS_CARD = `${import.meta.dirname}/ben.card.md`;

/** A session whose member an older version of the extension kept, which kept no network. */
async function keptByAnOlderVersion(t: TestContext, variables: Machine["environment"]): Promise<Scene> {
  const scene = await Scene.of(t, { variables });
  scene.pi.api.appendEntry("estafette-name", { name: "ben", card: BENS_CARD, session: scene.pi.id });
  await scene.startSession();
  return scene;
}

test("a name that an older version kept without a network comes back with its card where the person names none, and keeps the card with the network that the server says", async (t) => {
  const scene = await keptByAnOlderVersion(t, { STAND_IN_ONLY_NETWORK: "team" });
  assert.deepEqual(startedWith(scene), { member: [...BEN, "--card", BENS_CARD], network: undefined });
  await scene.connectServer();

  await scene.reload();

  assert.deepEqual(startedWith(scene), { member: [...BEN, "--card", BENS_CARD], network: "team" });
});

for (const [what, variables] of [
  ["a network", { ESTAFETTE_NETWORK: "local" }],
  ["an invitation", { ESTAFETTE_INVITATION: INVITATION }],
] as const) {
  test(`a name that an older version kept without a network comes back with its card though the person names ${what}, and is kept as of there`, async (t) => {
    const scene = await keptByAnOlderVersion(t, variables);
    assert.deepEqual(startedWith(scene), { member: [...BEN, "--card", BENS_CARD], network: undefined });
    await scene.connectServer();

    await takeUpWith(scene, { ESTAFETTE_NETWORK: "elsewhere", ESTAFETTE_INVITATION: undefined });

    assert.deepEqual(startedWith(scene), { member: [], network: undefined });
  });
}

test("a network by another name is another one though the same invitation stands beside both", async (t) => {
  const scene = await benOfTeam(t, { ESTAFETTE_NETWORK: "team", ESTAFETTE_INVITATION: INVITATION });

  await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });

  assert.deepEqual(startedWith(scene), { member: [], network: undefined });
});

test("the card of a ben of one network does not go on with a ben of another", async (t) => {
  const scene = await Scene.of(t, { variables: { STAND_IN_ONLY_NETWORK: "team" } });
  await scene.startSession();
  await scene.joins({ name: "ben", card: BENS_CARD });
  await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });
  await scene.joins({ name: "ben" });

  await scene.reload();

  assert.deepEqual(startedWith(scene), { member: BEN, network: undefined });
});

test("ben of `team`, taken up in a shell that names `local` beside a server of the person's that is ben of `local`, is told that he is in no network", async (t) => {
  const scene = await benOfTeam(t);
  await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });
  await scene.startServerThePersonRegistered();
  await scene.startServer();
  await scene.look();
  await scene.lookFor(LONGER_THAN_A_START_MS);
  await scene.lookFor(LONGER_THAN_A_START_MS);

  await scene.pi.type("estafette");

  assert.equal(scene.warnings()[0], IN_NO_NETWORK);
  assert.match(scene.pi.lastReport.text, /^messages: none can come: this session is in no network\. /m);
  assert.equal(scene.pi.lastReport.level, "warning");
});

test("the session's own server that is gone is told of though a server of the person's is a ben too", async (t) => {
  const scene = await benOfTeam(t);
  await scene.startServerThePersonRegistered();
  await scene.look();
  assert.match((await scene.pi.sectionsOfARun())["estafette"]!, /messages appear by themselves/);
  await scene.joinedBy.end();
  await scene.look();

  await scene.lookFor(LONGER_THAN_A_START_MS);

  assert.match(scene.warnings()[0] ?? "", /: the estafette server does not run\. /);
  assert.match((await scene.pi.sectionsOfARun())["estafette"]!, /no message appears by itself/);
});

test("of two servers that the person registered, the one that never joined is no fault beside the one that did", async (t) => {
  const scene = await benOfTeam(t);
  await scene.startServerThePersonRegistered();
  await scene.startServerThePersonRegisteredThatJoinsNobody();
  await scene.look();

  await scene.lookFor(LONGER_THAN_A_START_MS);
  await scene.pi.type("estafette");

  assert.deepEqual(scene.warnings(), []);
  assert.match(scene.pi.lastReport.text, /^messages: shown as they arrive$/m);
});

test("the session's own server that takes no connection leaves the model told so though a server of the person's is connected", async (t) => {
  const scene = await benOfTeam(t);
  await scene.startServerThePersonRegistered();
  await scene.joinedBy.stopListening();
  await scene.look();

  assert.match((await scene.pi.sectionsOfARun())["estafette"]!, /no message appears by itself/);
});
