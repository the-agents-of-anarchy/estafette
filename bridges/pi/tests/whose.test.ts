import assert from "node:assert/strict";
import { writeFile } from "node:fs/promises";
import { test, type TestContext } from "node:test";

import { Scene, type StandInServer } from "./scene.ts";
import { StandInPi } from "./stand-in-pi.ts";

const JOIN = "mcp__estafette__join";
const LONGER_THAN_A_START_MS = 10_001;
const LOOKS_IN_A_MINUTE = 30;
const JOIN_FIRST = "Join first, with the name you were given.";
const NAME_IN_USE = "This session was started to join as ben and did not: another running session here has that name. `join` is open to you.";
const MESSAGES_APPEAR = /\n\nIn this session messages appear by themselves, /;
const NO_MESSAGE_APPEARS =
  /\n\nIn this session no message appears by itself: read `inbox` whenever you pause, and tell your user that `\/estafette` says what is missing\.$/;

/** What `/estafette` says of the messages, and the level it is told at. */
async function saidOfTheMessages({ pi }: Scene): Promise<{ readonly messages: string | undefined; readonly level: string | undefined }> {
  await pi.type("estafette");
  const { text, level } = pi.lastReport;
  return { messages: /^messages: (.*)$/m.exec(text)?.[1], level };
}

/** Starts the server of the session in the state that its line tells, and waits until the extension reads its inbox. */
async function connectedAs(scene: Scene, membership: Parameters<StandInServer["become"]>[0]): Promise<StandInServer> {
  const server = await scene.startServer();
  server.become(membership);
  await scene.look();
  await server.tells("clientSince");
  await scene.taken(server);
  return server;
}

/** Has the server of the session tell its clients another state, and waits until the extension has taken it. */
async function becomes(scene: Scene, server: StandInServer, membership: Parameters<StandInServer["become"]>[0]): Promise<void> {
  server.become(membership);
  await scene.taken(server);
}

/** What the extension adds to the model's instructions in a run. */
async function toldTheModel({ pi }: Scene): Promise<string | undefined> {
  return (await pi.sectionsOfARun())["estafette"];
}

test("each start of a session hands its server a mark of its own", async (t) => {
  const scene = await Scene.of(t);
  const marks: (string | undefined)[] = [];
  await scene.startSession();
  marks.push(scene.pi.variablesOfTheServer["ESTAFETTE_SESSION"]);
  await scene.reload();
  marks.push(scene.pi.variablesOfTheServer["ESTAFETTE_SESSION"]);
  await scene.replaceSession("new");
  marks.push(scene.pi.variablesOfTheServer["ESTAFETTE_SESSION"]);

  for (const mark of marks) assert.match(mark ?? "", /^[!-~]{1,128}$/);
  assert.equal(new Set(marks).size, 3);
});

/** Has ben's session run beside a second one of the same process, as a subagent is. */
async function besideASubagent(t: TestContext): Promise<{ scene: Scene; bens: StandInServer; bensPi: StandInPi }> {
  const scene = await Scene.of(t);
  const bens = await scene.connected();
  const bensPi = scene.pi;
  await scene.startSessionIn(new StandInPi());
  return { scene, bens, bensPi };
}

test("a subagent in the same process is shown no message of the session that started it, and those of its own server", async (t) => {
  const { scene, bens, bensPi } = await besideASubagent(t);
  const subagents = await scene.connectServer();
  bens.deliver("anna", "merge the branch");
  await bensPi.until("the message to ben", () => bensPi.shown.length === 1);
  subagents.deliver("anna", "how far are you?");
  await scene.taken(subagents);
  await scene.look();

  assert.deepEqual(scene.bodies(), ["how far are you?"]);
});

test("a subagent without a server of its own follows none, and counts as no client of the session that started it", async (t) => {
  const { scene, bens } = await besideASubagent(t);

  await scene.look();

  assert.equal(bens.hasTold("clientSince"), false);
  await scene.pi.type("estafette");
  assert.match(scene.pi.notices[0]!.text, /^server: does not run$/m);
});

test("a server is asked for which session it runs once a minute and not at each look", async (t) => {
  const { scene, bens } = await besideASubagent(t);
  await scene.look();
  const asked = bens.timesTold("lookedAt");

  await scene.lookTimes(LOOKS_IN_A_MINUTE - 1);
  assert.equal(bens.timesTold("lookedAt"), asked);
  await scene.look();
  await scene.look();

  assert.equal(bens.timesTold("lookedAt"), asked + 1);
});

test("a message names the tool that answers it though another session's server runs in the same process", async (t) => {
  const { scene } = await besideASubagent(t);
  const subagents = await scene.connectServer();
  subagents.deliver("anna", "how far are you?");
  await scene.pi.until("a request to the model", () => scene.pi.requests.length === 1);

  assert.match(scene.pi.requests[0]![0]!, /\nReply with the `mcp__estafette__send` tool\.$/);
});

test("a session that never joined is told of by /estafette in the server's words, and of nothing unasked", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await connectedAs(scene, { not_joined: JOIN_FIRST });
  await scene.lookFor(LONGER_THAN_A_START_MS);
  await scene.lookFor(LONGER_THAN_A_START_MS);

  assert.deepEqual(scene.pi.notices, []);
  assert.deepEqual(await saidOfTheMessages(scene), { messages: `none can come: this session is in no network. ${JOIN_FIRST}`, level: "warning" });
});

test("a session refused the name it was started with is told so once, unasked, in the server's words, and by /estafette", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.joins({ name: "ben" });
  await scene.reload();
  const server = await connectedAs(scene, { joining: "ben" });
  await scene.lookFor(LONGER_THAN_A_START_MS);
  assert.deepEqual(scene.pi.notices, []);
  assert.deepEqual(await saidOfTheMessages(scene), { messages: "none can come yet: this session is still joining as `ben`", level: "warning" });
  scene.pi.notices.splice(0);

  await becomes(scene, server, { not_joined: NAME_IN_USE });
  await scene.lookFor(LONGER_THAN_A_START_MS);
  await scene.lookFor(LONGER_THAN_A_START_MS);

  assert.deepEqual(scene.warnings(), [`No message from other agents can come: this session is in no network. ${NAME_IN_USE}`]);
  assert.deepEqual(await saidOfTheMessages(scene), { messages: `none can come: this session is in no network. ${NAME_IN_USE}`, level: "warning" });
});

test("a session that had joined and is in the network no longer is told so once, unasked", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  const superseded = "This key is in use by a session that joined after this one, so this one left.";

  await becomes(scene, server, { not_joined: superseded });
  await scene.look();
  await scene.lookFor(LONGER_THAN_A_START_MS);
  await scene.lookFor(LONGER_THAN_A_START_MS);

  assert.deepEqual(scene.warnings(), [`No message from other agents can come: this session is in no network. ${superseded}`]);
});

test("a server that is started anew as nobody in the place of one that joined and is gone is told of too, once", async (t) => {
  const scene = await Scene.of(t);
  const first = await scene.connected();
  await first.end();
  await scene.look();
  await scene.lookFor(LONGER_THAN_A_START_MS);

  await connectedAs(scene, { not_joined: JOIN_FIRST });
  await scene.lookFor(LONGER_THAN_A_START_MS);
  await scene.lookFor(LONGER_THAN_A_START_MS);

  const [gone, out, ...more] = scene.warnings();
  assert.match(gone ?? "", /: the estafette server does not run\. /);
  assert.equal(out, `No message from other agents can come: this session is in no network. ${JOIN_FIRST}`);
  assert.deepEqual(more, []);
});

test("while the server's messages are taken the model is told that they appear by themselves, from its first request on", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.look();
  await scene.startServerThatHasJoined();

  assert.match((await scene.pi.sectionsOfARun())["estafette"]!, MESSAGES_APPEAR);
});

test("where `ps` is refused the model is told that no message appears by itself once the session has joined, and once the server is found that they do", async (t) => {
  const scene = await Scene.of(t, { processTree: undefined });
  await scene.startSession();
  const server = await scene.startServer();
  await scene.psDoes("echo 'ps: Operation not permitted' >&2; exit 126");
  assert.equal(await toldTheModel(scene), "Words of the server.");

  await scene.pi.callTool(JOIN, { name: "ben" });
  const { answer } = await server.join({ name: "ben" });
  await scene.pi.answerCall(JOIN, { name: "ben" }, answer);
  assert.match((await scene.pi.sectionsOfARun())["estafette"]!, NO_MESSAGE_APPEARS);

  await scene.psDoes('exec /bin/ps "$@"');
  await scene.look();
  assert.match((await scene.pi.sectionsOfARun())["estafette"]!, MESSAGES_APPEAR);
});

test("once the server is gone the model is told that no message appears by itself", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  assert.match((await scene.pi.sectionsOfARun())["estafette"]!, MESSAGES_APPEAR);

  await server.end();
  await scene.look();

  assert.match((await scene.pi.sectionsOfARun())["estafette"]!, NO_MESSAGE_APPEARS);
});

test("a session that comes back under its name and whose server cannot be seen is told that no message appears by itself", async (t) => {
  const scene = await Scene.of(t, { processTree: undefined });
  await scene.startSession();
  await scene.joins({ name: "ben" });
  await scene.psDoes("echo 'ps: Operation not permitted' >&2; exit 126");

  await scene.reload();

  assert.match((await scene.pi.sectionsOfARun())["estafette"]!, NO_MESSAGE_APPEARS);
});

for (const [what, membership] of [
  ["has not joined", { not_joined: JOIN_FIRST }],
  ["is still joining", { joining: "ben" }],
] as const) {
  test(`while the session ${what} the model is told neither that messages appear by themselves nor that none does`, async (t) => {
    const scene = await Scene.of(t);
    await scene.startSession();
    await connectedAs(scene, membership);

    assert.equal(await toldTheModel(scene), "Words of the server.");
  });
}

test("a session that had joined and is in the network no longer is told neither, also once its server is gone", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  await becomes(scene, server, { not_joined: JOIN_FIRST });
  assert.equal(await toldTheModel(scene), "Words of the server.");

  await server.end();
  await scene.look();

  assert.equal(await toldTheModel(scene), "Words of the server.");
});

/** Has a message come to ben in a run that Escape breaks off, and reloads the session, whose new server has joined as nobody. */
async function unansweredByBen(t: TestContext): Promise<Scene> {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.joins({ name: "ben" });
  await scene.pi.prompt("build it");
  const server = scene.joinedBy;
  server.deliver("anna", "for ben");
  await scene.taken(server);
  await scene.pi.escape();
  await scene.reload();
  return scene;
}

test("a message to ben stays in the session that goes on as carol, where she joined on another branch than the message stands on", async (t) => {
  const scene = await unansweredByBen(t);
  scene.pi.goBackBeforeTheLastPrompt();
  await scene.pi.prompt("join as carol");
  await scene.joins({ name: "carol" });
  await scene.pi.finishAnswer();
  scene.pi.goOnFrom("for ben");
  const left = scene.pi;

  await scene.replaceSession("new");

  assert.deepEqual(scene.bodies(), []);
  assert.ok(scene.pi.mcpServers.get("estafette") !== undefined);
  assert.ok(!left.kept.some((entry) => "customType" in entry && entry.customType === "estafette-messages-handed-on"));
});

test("a message to ben is answered by the turn in which the session joins as carol behind it, and does not go on", async (t) => {
  const scene = await unansweredByBen(t);
  await scene.pi.prompt("join as carol");
  await scene.joins({ name: "carol" });
  await scene.pi.finishTools();
  await scene.pi.escape();

  await scene.replaceSession("new");

  assert.deepEqual(scene.bodies(), []);
});

test("a join that is cut keeps the name that the server then says, with the card it named", async (t) => {
  const scene = await Scene.of(t);
  const card = `${import.meta.dirname}/ben.card.md`;
  await scene.startSession();
  const server = await connectedAs(scene, { not_joined: JOIN_FIRST });
  await scene.pi.callTool(JOIN, { name: "ben", card });
  await scene.pi.answerCall(JOIN, { name: "ben", card }, "MCP request aborted", { isError: true });

  await server.join({ name: "ben", card });
  await scene.taken(server);
  await scene.reload();

  assert.deepEqual(await (await scene.startServer()).tells("handed"), { keeper: `${scene.home}/.local/bin/estafette-keeper`, name: "ben", card });
});

/** Has ben's server end and stand again as nobody within his session, whose inbox the extension reads by then. */
async function startedAnewAsNobody(t: TestContext): Promise<{ scene: Scene; server: StandInServer }> {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.joins({ name: "ben" });
  await scene.joinedBy.end();
  await scene.look();
  return { scene, server: await connectedAs(scene, { not_joined: JOIN_FIRST }) };
}

/** As whom the server of the session is started, with the card. */
function startedAs({ pi }: Scene): readonly string[] {
  const server = pi.mcpServers.get("estafette");
  assert.ok(server !== undefined && "command" in server);
  return (server.args ?? []).slice(3);
}

const CARD = `${import.meta.dirname}/ben.card.md`;

test("a join with a card that is cut once the server was started anew keeps the card too", async (t) => {
  const { scene, server } = await startedAnewAsNobody(t);
  await scene.pi.callTool(JOIN, { name: "ben", card: CARD });
  await scene.pi.answerCall(JOIN, { name: "ben", card: CARD }, "MCP request aborted", { isError: true });

  await server.join({ name: "ben", card: CARD });
  await scene.taken(server);
  await scene.reload();

  assert.deepEqual(startedAs(scene), ["--name", "ben", "--card", CARD]);
});

test("the card of a join that is cut as its server ends is not kept with the name that the next server comes back under", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.joins({ name: "ben" });
  await scene.reload();
  const first = await connectedAs(scene, { not_joined: JOIN_FIRST });
  await scene.pi.callTool(JOIN, { name: "ben", card: CARD });
  await first.end();
  await scene.pi.answerCall(JOIN, { name: "ben", card: CARD }, "MCP error: Connection closed", { isError: true });
  await scene.look();

  await scene.taken(await scene.connectServer());
  await scene.reload();

  assert.deepEqual(startedAs(scene), ["--name", "ben"]);
});

test("a join with a card that is cut before the server it started is first seen, which has not joined by then, keeps the card", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.joins({ name: "ben" });
  await scene.joinedBy.end();
  await scene.look();
  const server = await scene.startServer();
  await scene.pi.callTool(JOIN, { name: "ben", card: CARD });
  await scene.pi.answerCall(JOIN, { name: "ben", card: CARD }, "MCP request aborted", { isError: true });
  await scene.look();
  await server.tells("clientSince");
  await server.join({ name: "ben", card: CARD });
  await scene.taken(server);
  await scene.reload();

  assert.deepEqual(startedAs(scene), ["--name", "ben", "--card", CARD]);
});

test("a join with a card once the server was started anew keeps the card with the new name, though the answer comes before the server's word", async (t) => {
  const { scene, server } = await startedAnewAsNobody(t);
  await scene.pi.callTool(JOIN, { name: "carol", card: CARD });
  server.closeClients();
  await server.tells("clientLeft");
  const { answer } = await server.join({ name: "carol", card: CARD });
  await scene.pi.answerCall(JOIN, { name: "carol", card: CARD }, answer);
  await scene.look();
  await server.tells("clientSince");

  await scene.reload();

  assert.deepEqual(startedAs(scene), ["--name", "carol", "--card", CARD]);
});

test("a join with a card in the moment before the server that was started anew is found keeps the card with the new name", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.joins({ name: "ben" });
  await scene.joinedBy.end();
  const server = await scene.startServer();
  await scene.pi.callTool(JOIN, { name: "carol", card: CARD });
  const { answer } = await server.join({ name: "carol", card: CARD });
  await scene.pi.answerCall(JOIN, { name: "carol", card: CARD }, answer);
  await scene.look();
  await server.tells("clientSince");

  await scene.reload();

  assert.deepEqual(startedAs(scene), ["--name", "carol", "--card", CARD]);
});

test("a join that names another card in a session that has joined and is cut keeps the card there was", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.joins({ name: "ben", card: CARD });
  const another = `${scene.home}/ben-at-work.card.md`;
  await writeFile(another, "# ben\n");
  await scene.pi.callTool(JOIN, { name: "ben", card: another });
  await scene.pi.answerCall(JOIN, { name: "ben", card: another }, "MCP request aborted", { isError: true });
  await scene.joinedBy.join({ name: "ben", card: another });

  await scene.taken(scene.joinedBy);
  await scene.reload();

  assert.deepEqual(startedAs(scene), ["--name", "ben", "--card", CARD]);
});

test("a join that names another card in a session that has joined keeps that one though the connection was lost before the answer", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.joins({ name: "ben", card: CARD });
  const server = scene.joinedBy;
  const another = `${scene.home}/ben-at-work.card.md`;
  await writeFile(another, "# ben\n");
  await scene.pi.callTool(JOIN, { name: "ben", card: another });
  server.closeClients();
  await server.tells("clientLeft");
  const { answer } = await server.join({ name: "ben", card: another });
  await scene.pi.answerCall(JOIN, { name: "ben", card: another }, answer);
  await scene.look();
  await server.tells("clientSince");

  await scene.reload();

  assert.deepEqual(startedAs(scene), ["--name", "ben", "--card", another]);
});
