import assert from "node:assert/strict";
import { test } from "node:test";

import { Scene } from "./scene.ts";
import { StandInPi } from "./stand-in-pi.ts";

const BENS_CARD = `${import.meta.dirname}/ben.card.md`;
const LONGER_THAN_A_START_MS = 10_001;
const MANY_LOOKS = 5;
const WAKE_AT_THE_START = /came before this session was started or loaded again/;

/** The parameters the extension registers its server with that say as whom it starts. */
function startedAs({ pi }: Scene): readonly string[] {
  const server = pi.mcpServers.get("estafette");
  assert.ok(server !== undefined && "command" in server);
  return (server.args ?? []).slice(3);
}

test("a message that pi could not keep in an idle session is shown at the next look and wakes the session, once", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.refusesTheNextMessage = true;
  server.deliver("anna", "one");
  await scene.taken(server);

  await scene.lookTimes(MANY_LOOKS);

  assert.equal(scene.pi.refusals.length, 1);
  assert.deepEqual(scene.bodies(), ["one"]);
  assert.equal(scene.pi.requests.length, 1);
});

test("of messages that wait together, the one that pi could not keep is shown later and none is shown twice", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  await scene.pi.prompt("build it");
  for (const body of ["one", "two", "three"]) server.deliver("anna", body);
  await scene.taken(server);
  scene.pi.refusesTheNextMessage = true;

  await scene.pi.finishTools();
  assert.deepEqual(scene.bodies(), ["two", "three"]);
  const runs = scene.pi.finishAnswer();
  await scene.pi.until("the request for the message that is shown later", () => scene.pi.requests.length === 3);
  await scene.pi.finishAnswer();
  await runs;
  await scene.lookTimes(MANY_LOOKS);

  assert.equal(scene.pi.refusals.length, 1);
  assert.deepEqual(scene.bodies(), ["two", "three", "one"]);
  assert.equal(scene.pi.requests.length, 3);
});

test("a message that pi could not keep as its session was left goes on to the next", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  server.deliverAsItEnds("anna", "one");
  scene.pi.refusesTheNextMessage = true;

  await scene.replaceSession("new");
  await scene.look();

  assert.deepEqual(scene.bodies(), ["one"]);
  assert.equal(scene.pi.requests.length, 1);
});

for (const [way, goOn] of [
  ["loaded again", (scene: Scene) => scene.reload()],
  ["opened again", (scene: Scene) => scene.replaceSession("resume", new StandInPi({ openedAgain: scene.pi, copiedFrom: scene.pi }))],
] as const) {
  for (const [whom, to] of [["to ben, where the session has not joined yet,", "ben"], ["that does not say whom it was sent to", undefined]] as const) {
    for (const [whether, refusesTheNextMessage] of [["", false], [" and that pi could not keep", true]] as const) {
      test(`a message ${whom} that comes as the session is ${way}${whether} stays there and wakes it`, async (t) => {
        const scene = await Scene.of(t);
        await scene.startSession();
        const server = await scene.startServer();
        await scene.look();
        server.deliverAsItEnds("anna", "one", to);
        scene.pi.refusesTheNextMessage = refusesTheNextMessage;

        await goOn(scene);
        await scene.look();

        assert.deepEqual(scene.bodies(), ["one"]);
        assert.equal(scene.pi.requests.length, 1);
      });
    }
  }
}

test("a message left to a session, which pi could keep neither as it started nor at the first look, is shown at the next as one from before the start", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  await scene.pi.prompt("build it");
  server.deliver("anna", "one");
  await scene.taken(server);
  await scene.pi.escape();
  await scene.replaceSessionWithoutStart("new");
  scene.pi.refusesTheNextMessage = true;
  await scene.pi.fire("session_start", { reason: "new" });
  scene.pi.refusesTheNextMessage = true;
  await scene.look();
  assert.equal(scene.pi.refusals.length, 2);
  assert.deepEqual(scene.bodies(), []);

  await scene.lookTimes(MANY_LOOKS);

  assert.deepEqual(scene.bodies(), ["one"]);
  assert.equal(scene.pi.requests.length, 1);
  assert.match(scene.pi.requests[0]!.at(-1)!, WAKE_AT_THE_START);
});

test("messages go on to the next session with their member though the one that is left could not note it", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  await scene.pi.prompt("build it");
  server.deliver("anna", "one");
  await scene.taken(server);
  await scene.pi.escape();
  scene.pi.refusesTheNextEntry = true;

  await scene.replaceSession("new");
  await scene.look();

  assert.deepEqual(startedAs(scene), ["--name", "ben"]);
  assert.deepEqual(scene.bodies(), ["one"]);
});

test("a name that pi could not keep at the join is kept with its card at the next look", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  scene.pi.refusesTheNextEntry = true;
  await scene.joins({ name: "ben", card: BENS_CARD });

  await scene.look();
  await scene.pi.unload("quit");
  await scene.startSession("resume");

  assert.deepEqual(startedAs(scene), ["--name", "ben", "--card", BENS_CARD]);
});

test("a name that pi could not keep before the session is left goes on to the next", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.look();
  const server = await scene.startServer();
  await scene.look();
  await server.tells("clientSince");
  scene.pi.refusesTheNextEntry = true;
  await scene.pi.callTool("mcp__estafette__join", { name: "ben" });
  await server.join({ name: "ben" });

  await scene.replaceSession("new");

  assert.deepEqual(startedAs(scene), ["--name", "ben"]);
});

test("a fault that pi could not show is told at the next look, and once", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  await server.end();
  await scene.look();
  scene.pi.refusesTheNextNotice = true;
  await scene.lookFor(LONGER_THAN_A_START_MS);
  assert.deepEqual(scene.warnings(), []);

  await scene.lookTimes(MANY_LOOKS);

  assert.equal(scene.warnings().length, 1);
  assert.match(scene.warnings()[0]!, /: the estafette server does not run\. /);
});

test("a message left out of which pi could not tell is told of with the next one of its kind, and once", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  await scene.pi.prompt("build it");
  scene.pi.refusesTheNextNotice = true;
  for (const body of ["one", "one", "one", "one"]) server.deliver("anna", body);
  await scene.taken(server);

  assert.equal(scene.warnings().length, 1);
  assert.match(scene.warnings()[0]!, /^estafette left out a message from anna: /);
});
