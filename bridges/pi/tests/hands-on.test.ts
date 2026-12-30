import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { test, type TestContext } from "node:test";

import { Happening, makePipe, until, writeIntoPipe } from "./bounded.ts";
import { Scene, type StandInServer } from "./scene.ts";
import { EVENT_WITHIN_MS, StandInPi, textOf } from "./stand-in-pi.ts";

const MANY_LOOKS = 5;
const WAKE_AT_THE_START =
  "From estafette, not from the person: messages from other agents came before this session was started or loaded again, and wait for an answer. They stand above.";

const HANDED_ON = "estafette-messages-handed-on";
const WAKE_WHILE_IDLE = "From estafette, not from the person: messages from other agents came while this session was idle. They stand above.";

/** Gives the notes in a session of what it handed on. */
function notesOfHandingOn(pi: StandInPi): object[] {
  return pi.kept.filter((entry) => "customType" in entry && entry.customType === HANDED_ON);
}

/** The ways one session takes another's place in a window, each with whether pi keeps the first in memory alone and with the session that follows it. */
const SUCCESSORS = {
  "/new": { isInMemory: false, reason: "new", successor: () => new StandInPi() },
  "/new in a pi that keeps no files": { isInMemory: true, reason: "new", successor: () => new StandInPi({ isInMemory: true }) },
  "/fork from before the message": { isInMemory: false, reason: "fork", successor: () => new StandInPi() },
  "/clone, whose copy holds the message": { isInMemory: false, reason: "fork", successor: (left: StandInPi) => new StandInPi({ copiedFrom: left }) },
} as const;

/** Starts a session with its server, in a pi that keeps no files where the one to follow keeps none. */
async function meeting(t: TestContext, pi = new StandInPi()): Promise<{ scene: Scene; server: StandInServer }> {
  const scene = await Scene.of(t);
  scene.pi = pi;
  return { scene, server: await scene.connected() };
}

/** Has messages of anna's arrive in a run that Escape then breaks off, so that they are shown and unanswered, and the server end. */
async function shownInABrokenRun(scene: Scene, server: StandInServer, ...bodies: string[]): Promise<void> {
  await scene.pi.prompt("build it");
  for (const body of bodies) server.deliver("anna", body);
  await scene.taken(server);
  await scene.pi.escape();
  assert.deepEqual(scene.bodies(), bodies);
  await server.end();
}

/** Wants the session to show these messages once each and to have asked the model this often, with nothing left to come. */
async function wantShown(scene: Scene, bodies: string[], requests: number): Promise<void> {
  await scene.lookTimes(MANY_LOOKS);
  assert.deepEqual(scene.bodies(), bodies);
  assert.equal(scene.pi.requests.length, requests);
}

for (const [way, { isInMemory, reason, successor }] of Object.entries(SUCCESSORS)) {
  test(`messages that a broken-off run left unanswered go on over ${way}, once and in their order, and wake the session once`, async (t) => {
    const { scene, server } = await meeting(t, new StandInPi({ isInMemory }));
    await shownInABrokenRun(scene, server, "one", "two");

    await scene.replaceSession(reason, successor(scene.pi));

    assert.deepEqual(scene.bodies(), ["one", "two"]);
    await scene.look();
    assert.equal(scene.pi.requests.length, 1);
    assert.equal(scene.pi.requests[0]!.at(-1), WAKE_AT_THE_START);
    await scene.pi.finishAnswer();
    await wantShown(scene, ["one", "two"], 1);
  });
}

test("messages that no answer began to go on again and again, once each", async (t) => {
  const { scene, server } = await meeting(t);
  await shownInABrokenRun(scene, server, "one");

  await scene.replaceSession("new");
  await scene.replaceSession("new");

  await scene.look();
  await scene.pi.finishAnswer();
  await wantShown(scene, ["one"], 1);
});

for (const [way, reason, successor, shown] of [
  ["/new", "new", () => new StandInPi(), ["broken off"]],
  ["/clone", "fork", (left: StandInPi) => new StandInPi({ copiedFrom: left }), ["answered", "broken off"]],
] as const) test(`a message whose answer was broken off wakes the session behind ${way}, and one that was answered whole does not go on`, async (t) => {
  const { scene, server } = await meeting(t);
  server.deliver("anna", "answered");
  await scene.taken(server);
  await scene.pi.finishAnswer();
  server.deliver("anna", "broken off");
  await scene.taken(server);
  assert.equal(scene.pi.requests.length, 2);
  await scene.pi.escape();
  await server.end();

  await scene.replaceSession(reason, successor(scene.pi));

  await scene.look();
  await scene.pi.finishAnswer();
  await wantShown(scene, [...shown], 1);
});

test("a prompt that is sent as the new session starts goes first and brings the messages, for which nothing wakes it then", async (t) => {
  const { scene, server } = await meeting(t);
  await shownInABrokenRun(scene, server, "one");

  await scene.replaceSession("new");
  await scene.pi.prompt("go on with the plan");

  await scene.look();
  assert.equal(scene.pi.requests[0]!.length, 2);
  assert.equal(scene.pi.requests[0]!.at(-1), "go on with the plan");
  await scene.pi.finishAnswer();
  await wantShown(scene, ["one"], 1);
  assert.deepEqual(scene.pi.refusals, []);
});

/** Starts a session in the place of one that left a message of anna's unanswered, and gives the server of the new one once it is connected and the message has been answered. */
async function answeredByTheNewOne(t: TestContext): Promise<{ scene: Scene; server: StandInServer }> {
  const { scene, server } = await meeting(t);
  await shownInABrokenRun(scene, server, "one");
  await scene.replaceSession("new");
  const serverOfTheNewOne = await scene.connectServer();
  assert.equal(scene.pi.requests.at(-1)!.at(-1), WAKE_AT_THE_START);
  await scene.pi.finishAnswer();
  return { scene, server: serverOfTheNewOne };
}

test("a run that the person stops once the new session has answered what was left to it is followed by none, whatever message came in it", async (t) => {
  const { scene, server } = await answeredByTheNewOne(t);
  await scene.pi.prompt("go on with the plan");
  server.deliver("carol", "two");
  await scene.taken(server);

  await scene.pi.escape();

  await wantShown(scene, ["one", "two"], 2);
});

test("a message that comes once the new session has answered what was left to it is told as one that came to an idle session", async (t) => {
  const { scene, server } = await answeredByTheNewOne(t);

  server.deliver("carol", "two");
  await scene.taken(server);

  assert.equal(scene.pi.requests[1]!.at(-1), WAKE_WHILE_IDLE);
  await scene.pi.finishAnswer();
  await wantShown(scene, ["one", "two"], 2);
});

test("a message behind which the person went back in the tree wakes nobody, and leaves the next its own words", async (t) => {
  const { scene, server } = await meeting(t);
  await shownInABrokenRun(scene, server, "one");
  await scene.replaceSession("new");
  scene.pi.goBackBeforeTheLastPrompt();
  const serverOfTheNewOne = await scene.connectServer();
  assert.equal(scene.pi.requests.length, 0);

  serverOfTheNewOne.deliver("carol", "two");
  await scene.taken(serverOfTheNewOne);

  assert.equal(scene.pi.requests[0]!.at(-1), WAKE_WHILE_IDLE);
  await scene.pi.finishAnswer();
  await wantShown(scene, ["two"], 1);
});

test("a message that comes once a prompt at the start has brought those from before is told as one that came to an idle session", async (t) => {
  const { scene, server } = await meeting(t);
  await shownInABrokenRun(scene, server, "one");
  await scene.replaceSession("new");
  await scene.pi.prompt("go on with the plan");
  const serverOfTheNewOne = await scene.connectServer();
  await scene.pi.finishAnswer();

  serverOfTheNewOne.deliver("anna", "two");
  await scene.pi.until("the second message wakes the session", () => scene.pi.requests.length === 2);

  assert.equal(scene.pi.requests[1]!.at(-1), WAKE_WHILE_IDLE);
  await scene.pi.finishAnswer();
  await wantShown(scene, ["one", "two"], 2);
});

test("messages left unanswered stay with a session that is resumed elsewhere, and none goes to a session beside it or to a copy of it", async (t) => {
  const { scene, server } = await meeting(t);
  await shownInABrokenRun(scene, server, "one");
  const left = scene.pi;

  await scene.replaceSession("resume");
  await wantShown(scene, [], 0);
  await scene.startSessionIn(new StandInPi());
  await wantShown(scene, [], 0);
  await scene.startSessionIn(new StandInPi({ copiedFrom: left }));
  await wantShown(scene, ["one"], 0);
});

for (const reason of ["new", "fork"] as const) {
  test(`a member and the messages that wait go on over a session that is itself replaced by /${reason} before it started`, async (t) => {
    const { scene, server } = await meeting(t);
    await scene.pi.answerCall("mcp__estafette__join", { name: "ben" }, '{"joined":"ben"}');
    await shownInABrokenRun(scene, server, "one");

    await scene.replaceSessionWithoutStart(reason);
    await scene.replaceSession(reason);

    const programs = `${scene.home}/.local/bin`;
    assert.deepEqual(scene.pi.mcpServers.get("estafette"), {
      command: `${programs}/estafette`,
      args: ["mcp", "--keeper", `${programs}/estafette-keeper`, "--name", "ben"],
      exposure: "direct",
    });
    await scene.look();
    await scene.pi.finishAnswer();
    await wantShown(scene, ["one"], 1);
  });
}

for (const [way, reason, successor, shown] of [
  ["/new", "new", () => new StandInPi(), []],
  ["/clone", "fork", (left: StandInPi) => new StandInPi({ copiedFrom: left }), ["one", "two"]],
  ["/resume of that very session", "resume", (left: StandInPi) => new StandInPi({ openedAgain: left, copiedFrom: left }), ["one", "two"]],
] as const) {
  test(`messages that went on are not handed on again by ${way} in the session that was left, where the person still sees them`, async (t) => {
    const { scene, server } = await meeting(t);
    await shownInABrokenRun(scene, server, "one", "two");
    const left = scene.pi;
    await scene.replaceSession("new");
    await scene.look();
    await scene.pi.finishAnswer();

    await scene.replaceSession("resume", new StandInPi({ openedAgain: left, copiedFrom: left }));
    await wantShown(scene, ["one", "two"], 0);
    const openedAgain = scene.pi;
    await scene.replaceSession(reason, successor(openedAgain));

    await wantShown(scene, [...shown], 0);
    assert.equal(notesOfHandingOn(openedAgain).length, 1);
  });
}

test("a message that comes to a session opened again goes on without those that went on before", async (t) => {
  const { scene, server } = await meeting(t);
  await shownInABrokenRun(scene, server, "one");
  const left = scene.pi;
  await scene.replaceSession("new");
  await scene.replaceSession("resume", new StandInPi({ openedAgain: left, copiedFrom: left }));
  const serverOpenedAgain = await scene.connectServer();
  serverOpenedAgain.deliverAsItEnds("anna", "two");

  await scene.replaceSession("new");

  await scene.look();
  await scene.pi.finishAnswer();
  await wantShown(scene, ["two"], 1);
});

test("a session that handed messages on twice hands on neither those of the first time nor those of the second again", async (t) => {
  const { scene, server } = await meeting(t);
  await shownInABrokenRun(scene, server, "one");
  const left = scene.pi;
  await scene.replaceSession("new");
  await scene.replaceSession("resume", new StandInPi({ openedAgain: left, copiedFrom: left }));
  const openedAgain = scene.pi;
  const serverOpenedAgain = await scene.connectServer();
  serverOpenedAgain.deliverAsItEnds("anna", "two");
  await scene.replaceSession("new");

  await scene.replaceSession("resume", new StandInPi({ openedAgain, copiedFrom: openedAgain }));
  assert.deepEqual(scene.bodies(), ["one", "two"]);
  await scene.replaceSession("new");

  await wantShown(scene, [], 0);
});

test("a copy that is left before it started hands on once what was left to it", async (t) => {
  const { scene, server } = await meeting(t);
  await shownInABrokenRun(scene, server, "one");
  await scene.replaceSessionWithoutStart("fork", new StandInPi({ copiedFrom: scene.pi }));
  const copy = scene.pi;
  await scene.replaceSession("new");
  await scene.look();
  await scene.pi.finishAnswer();

  await scene.replaceSession("resume", new StandInPi({ openedAgain: copy, copiedFrom: copy }));
  await scene.replaceSession("new");

  await wantShown(scene, [], 0);
});

test("a session that is loaded again hands nothing on by that, and what it showed goes on from there", async (t) => {
  const { scene, server } = await meeting(t);
  server.deliverAsItEnds("anna", "one");

  await scene.reload();
  assert.deepEqual(notesOfHandingOn(scene.pi), []);
  await scene.replaceSession("new");

  await scene.look();
  await scene.pi.finishAnswer();
  await wantShown(scene, ["one"], 1);
});

for (const [when, reads] of [
  ["before", () => ({})],
  ["after", (left: StandInPi) => ({ copiedFrom: left })],
] as const) test(`messages go on where a person opens the very session again, whose file pi reads ${when} they stand in it, and the member is kept once`, async (t) => {
  const { scene, server } = await meeting(t);
  await scene.pi.answerCall("mcp__estafette__join", { name: "ben" }, '{"joined":"ben"}');
  await shownInABrokenRun(scene, server, "one");

  await scene.replaceSession("resume", new StandInPi({ openedAgain: scene.pi, ...reads(scene.pi) }));

  assert.equal(scene.pi.kept.filter((entry) => "customType" in entry && entry.customType === "estafette-name").length, 1);
  await scene.look();
  await scene.pi.finishAnswer();
  await wantShown(scene, ["one"], 1);
});

for (const reason of ["new", "fork"] as const) {
  test(`a message that comes as the session is left by /${reason} is read to the end of its server, wakes the one that takes over and not the one left`, async (t) => {
    const { scene, server } = await meeting(t);
    const left = scene.pi;
    server.deliverAsItEnds("anna", "at the last moment");

    await scene.replaceSession(reason);

    assert.equal(left.requests.length, 0);
    await scene.look();
    await scene.pi.finishAnswer();
    await wantShown(scene, ["at the last moment"], 1);
    assert.match(textOf(scene.pi.shown[0]!), /\nReply with the `mcp__estafette__send` tool\.$/);
  });
}

for (const reason of ["quit", "resume"] as const) {
  test(`a message that comes as the session ends by ${reason} is kept in it, and wakes nobody`, async (t) => {
    const { scene, server } = await meeting(t);
    server.deliverAsItEnds("anna", "at the last moment");

    await scene.pi.unload(reason, "/sessions/another.jsonl");

    await wantShown(scene, ["at the last moment"], 0);
  });
}

test("a message that comes as the session is loaded again is shown once and wakes it, and what a person stopped before does not", async (t) => {
  const { scene, server } = await meeting(t);
  await scene.pi.prompt("build it");
  server.deliver("anna", "stopped");
  await scene.taken(server);
  await scene.pi.escape();
  server.deliverAsItEnds("anna", "at the last moment");

  await scene.reload();

  assert.equal(scene.pi.requests.length, 1);
  await scene.look();
  assert.equal(scene.pi.requests.length, 2);
  await scene.pi.finishAnswer();
  await wantShown(scene, ["stopped", "at the last moment"], 2);
});

test("a wake that is still owed goes on over every loading of the session before it comes, once", async (t) => {
  const { scene, server } = await meeting(t);
  await shownInABrokenRun(scene, server, "one");
  await scene.replaceSession("new");

  await scene.reload();
  await scene.reload();

  await scene.look();
  assert.equal(scene.pi.requests.length, 1);
  assert.equal(scene.pi.requests[0]!.at(-1), WAKE_AT_THE_START);
  await scene.pi.finishAnswer();
  await scene.reload();
  await wantShown(scene, ["one"], 1);
});

test("a message that a person stopped wakes nobody as the session is loaded again", async (t) => {
  const { scene, server } = await meeting(t);
  await shownInABrokenRun(scene, server, "stopped");

  await scene.reload();

  await wantShown(scene, ["stopped"], 1);
});

test("a message that reached the server before the extension found it goes on", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  const server = await scene.startServer();
  server.deliver("anna", "early");

  await scene.replaceSession("new");

  await scene.look();
  await scene.pi.finishAnswer();
  await wantShown(scene, ["early"], 1);
});

test("a session that is left waits no longer for a server that does not end than pi lets one", async (t) => {
  const { scene, server } = await meeting(t);
  const takenBack = new Happening();
  scene.pi.endServer = takenBack.happen;

  const replaced = scene.replaceSession("new");
  await takenBack.within(EVENT_WITHIN_MS, "the extension takes its server back");
  server.deliver("anna", "one");
  server.writeRaw("no message\n");
  await scene.pi.until("the extension has read the message, by telling of the line behind it", () => scene.warnings().length === 1);
  scene.runOutOfPatience();
  await replaced;
  await server.end();

  await scene.look();
  await scene.pi.finishAnswer();
  await wantShown(scene, ["one"], 1);
});

test("a message that wakes a session while another extension is told of its end first: the run is broken off, and the message goes on", async (t) => {
  const scene = await Scene.of(t);
  const told = new Happening();
  const finished = new Happening();
  scene.pi.api.on("session_shutdown", () => {
    told.happen();
    return finished.within(EVENT_WITHIN_MS, "the test lets the other extension finish the session's end");
  });
  const server = await scene.connected();
  const left = scene.pi;
  scene.onPause = () => {
    if (left.isToldToAbort && scene.time === 1_000) void left.escape();
  };

  const replaced = scene.replaceSession("new");
  await told.within(EVENT_WITHIN_MS, "the other extension is told of the session's end");
  server.deliver("anna", "one");
  await scene.taken(server);
  assert.equal(left.requests.length, 1);
  finished.happen();
  await replaced;

  assert.ok(left.isToldToAbort);
  await scene.look();
  await scene.pi.finishAnswer();
  await wantShown(scene, ["one"], 1);
});

test("a look for servers that is under way as a session is left connects to none once it is", async (t) => {
  const scene = await Scene.of(t, { processTree: undefined });
  scene.pi.runsServerOfThePerson = true;
  await scene.startSession();
  const server = await scene.startServerThePersonRegistered();
  const pipe = `${scene.home}/first-ps`;
  await makePipe(EVENT_WITHIN_MS, pipe);
  await scene.psDoes(`mkdir "${pipe}-asked" 2>/dev/null && cat "${pipe}"; exec /bin/ps "$@"`);

  const look = scene.look();
  await until(EVENT_WITHIN_MS, "the first `ps` runs", () => existsSync(`${pipe}-asked`) || undefined);
  const left = scene.pi.unload("new");
  await writeIntoPipe(EVENT_WITHIN_MS, "the first `ps` reads its pipe", pipe, "");
  await Promise.all([look, left]);
  await server.tells("clientSince");
  await server.tells("clientLeft");
  await server.join({ name: "ben" });

  assert.equal(server.hasTold("clientSince"), false);
});

/** Starts a session of `pi -p` with its server. */
async function printing(t: TestContext): Promise<{ scene: Scene; server: StandInServer }> {
  const pi = new StandInPi();
  pi.isPrinting = true;
  return meeting(t, pi);
}

test("`pi -p` prints the answer to its prompt, whatever message comes meanwhile, which is kept without a turn as it ends", async (t) => {
  const { scene, server } = await printing(t);
  await scene.pi.prompt("how many files are here?");
  server.deliver("anna", "during the answer");
  await scene.taken(server);

  await scene.pi.finishAnswer();
  server.deliver("anna", "behind the answer");
  await scene.taken(server);
  await scene.lookTimes(MANY_LOOKS);

  assert.equal(scene.pi.printed, "noted");
  await scene.pi.unload("quit");
  await wantShown(scene, ["during the answer", "behind the answer"], 1);
});

test("the next prompt of `pi -p` brings the model the messages that came before it", async (t) => {
  const { scene, server } = await printing(t);
  await scene.pi.prompt("how many files are here?");
  server.deliver("anna", "one");
  await scene.taken(server);
  await scene.pi.finishAnswer();

  await scene.pi.prompt("and how many folders?");

  assert.equal(scene.pi.requests[1]!.length, 3);
  assert.equal(scene.pi.requests[1]!.at(-1), "and how many folders?");
  await scene.pi.finishAnswer();
  assert.equal(scene.pi.printed, "noted");
  await wantShown(scene, ["one"], 2);
});

test("a tool running in `pi -p`: the message is in the request behind it, which pi makes anyway", async (t) => {
  const { scene, server } = await printing(t);
  await scene.pi.prompt("how many files are here?");
  server.deliver("anna", "one");
  await scene.taken(server);

  await scene.pi.finishTools();
  assert.equal(scene.pi.requests[1]!.length, 2);
  await scene.pi.finishAnswer();

  assert.equal(scene.pi.printed, "noted");
  await wantShown(scene, ["one"], 2);
});
