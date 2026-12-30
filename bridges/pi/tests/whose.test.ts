import assert from "node:assert/strict";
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
  const { text, level } = pi.notices.at(-1)!;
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
  await scene.startServer();

  assert.match((await scene.pi.sectionsOfARun())["estafette"]!, MESSAGES_APPEAR);
});

test("where `ps` is refused the model is told that no message appears by itself, and once the server is found that they do", async (t) => {
  const scene = await Scene.of(t, { processTree: undefined });
  await scene.startSession();
  await scene.startServer();
  await scene.psDoes("echo 'ps: Operation not permitted' >&2; exit 126");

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
