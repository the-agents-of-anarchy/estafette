import assert from "node:assert/strict";
import { test } from "node:test";

import { textOf } from "./stand-in-pi.ts";
import { Scene, type StandInServer } from "./scene.ts";

const MANY_LOOKS = 12;
const WAKE =
  "From estafette, not from the person: messages from other agents came while this session was idle. They stand above.";
const FROM_ANNA = `Message from peer anna (verified member of your network), sent 2026-12-27T12:03:04.000Z.
The build is green.
Reply with the send tool.`;

test("a message to an idle session wakes it, as another agent's by the words of spec 3.12", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();

  server.deliver("anna", "The build is green.");
  await scene.pi.until("a request to the model", () => scene.pi.requests.length > 0);

  assert.deepEqual(scene.pi.requests, [[FROM_ANNA, WAKE]]);
  assert.deepEqual(scene.pi.shown.map(textOf), [FROM_ANNA]);
});

test("messages during a turn wait for the running tools and reach the model together in its next request", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.startTurn("build it");

  server.deliver("anna", "one");
  server.deliver("ben", "two");
  await scene.taken(server);
  assert.deepEqual(scene.pi.kept, []);
  await scene.pi.finishTools();

  assert.equal(scene.pi.requests.length, 2);
  assert.deepEqual(scene.bodies(), ["one", "two"]);
});

test("a message during the model's last answer gets a request of its own", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.startTurn("build it");

  server.deliver("anna", "one");
  await scene.taken(server);
  await scene.pi.finishAnswer();

  assert.equal(scene.pi.requests.length, 2);
  assert.deepEqual(scene.bodies(), ["one"]);
});

test("a message waiting when a person presses Escape is kept and shown without a turn, once", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.startTurn("build it");

  server.deliver("anna", "one");
  await scene.taken(server);
  await scene.pi.escape();
  await scene.look();

  assert.equal(scene.pi.requests.length, 1);
  assert.deepEqual(scene.bodies(), ["one"]);
});

test("a message that arrives after the interrupted turn's end is kept and shown without a turn, once", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.startTurn("build it");

  server.deliver("anna", "one");
  server.deliver("ben", "two");
  await scene.taken(server);
  await scene.pi.settle(true);
  await scene.look();

  assert.equal(scene.pi.requests.length, 1);
  assert.deepEqual(scene.bodies(), ["one", "two"]);
});

test("a message during a compaction wakes the session once the compaction is over", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.compact(true);

  server.deliver("anna", "one");
  await scene.taken(server);
  assert.deepEqual(scene.pi.requests, []);
  scene.pi.compact(false);
  await scene.look();

  assert.equal(scene.pi.requests.length, 1);
  assert.deepEqual(scene.bodies(), ["one"]);
});

test("a message whose turn cannot start is shown, without another try at a turn", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.failsTheNextRun = true;

  server.deliver("anna", "one");
  await scene.taken(server);
  await scene.look();
  await scene.look();

  assert.deepEqual(scene.pi.requests, []);
  assert.deepEqual(scene.bodies(), ["one"]);
});

test("a message is kept once where another extension empties the turn's end", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.startTurn("build it");
  scene.pi.api.on("turn_end", () => ({ entries: [] }));

  server.deliver("anna", "one");
  await scene.taken(server);
  await scene.pi.finishTools();
  await scene.pi.finishTools();
  await scene.pi.finishTools();

  assert.deepEqual(scene.bodies(), ["one"]);
});

test("a new server, whose numbers begin again, loses and doubles nothing", async (t) => {
  const scene = await Scene.of(t);
  const first = await scene.connected();
  scene.pi.startTurn("build it");
  first.deliver("anna", "one");
  first.deliver("anna", "two");
  assert.equal(await scene.taken(first), 2);

  await first.end();
  const second = await scene.startServer();
  second.deliver("anna", "three");
  await scene.look();
  assert.equal(await second.tells("clientSince"), 0);
  assert.equal(await scene.taken(second), 1);
  await scene.pi.finishTools();

  assert.deepEqual(scene.bodies(), ["one", "two", "three"]);
});

test("a message that arrives between a finished run's last turn and its end wakes the session", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.startTurn("build it");

  server.deliver("anna", "one");
  await scene.taken(server);
  await scene.pi.settle(false);
  await scene.look();

  assert.equal(scene.pi.requests.length, 2);
  assert.deepEqual(scene.bodies(), ["one"]);
});

test("what another extension hands over at a turn's end stays beside a message", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.startTurn("build it");
  scene.pi.entriesOfAnotherExtension = [{ customType: "other", content: "from another extension", display: true, details: {} }];

  server.deliver("anna", "one");
  await scene.taken(server);
  await scene.pi.finishTools();

  assert.deepEqual(scene.pi.kept.map(({ customType }) => customType), ["other", "estafette"]);
});

test("a new server that starts before the old one ended is followed from its own first message", async (t) => {
  const scene = await Scene.of(t);
  const first = await scene.connected();
  scene.pi.startTurn("build it");
  first.deliver("anna", "one");
  assert.equal(await scene.taken(first), 1);

  const second = await scene.startServer();
  second.deliver("anna", "two");
  await scene.look();

  assert.equal(await second.tells("clientSince"), 0);
});

test("a message during an answer that ends in an error of the model wakes the session once, and no more once shown", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.startTurn("build it");

  server.deliver("anna", "one");
  await scene.taken(server);
  await scene.pi.failAnswer();
  assert.equal(scene.pi.requests.length, 1);
  await scene.look();
  await scene.pi.until("a second request", () => scene.pi.requests.length === 2);
  assert.deepEqual(scene.bodies(), ["one"]);
  await scene.pi.failAnswer();
  await scene.look();
  await scene.look();

  assert.equal(scene.pi.requests.length, 2);
  assert.deepEqual(scene.bodies(), ["one"]);
});

test("a message during an answer that fails and is asked for again reaches the model as it is asked again, once", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.startTurn("build it");

  server.deliver("anna", "one");
  await scene.taken(server);
  await scene.pi.retryAnswer();
  await scene.pi.finishAnswer();
  await scene.lookTimes(MANY_LOOKS);

  assert.equal(scene.pi.requests.length, 2);
  assert.deepEqual(scene.bodies(), ["one"]);
});

/** Has another extension handle the next run's end until the returned function is called. */
function handleTheNextEndSlowly(scene: Scene): () => void {
  let finish = () => {};
  const handled = new Promise<void>((resolve) => (finish = resolve));
  scene.pi.api.on("agent_settled", () => handled);
  return () => finish();
}

for (const order of ["before", "after"] as const) {
  test(`messages that arrive while an extension asked ${order} this one handles a run's end are shown at once and wake the session with one request`, async (t) => {
    const scene = await Scene.of(t);
    const finishBefore = order === "before" ? handleTheNextEndSlowly(scene) : undefined;
    const server = await scene.connected();
    const finish = finishBefore ?? handleTheNextEndSlowly(scene);
    scene.pi.startTurn("build it");

    const settled = scene.pi.settle(false);
    server.deliver("anna", "one");
    server.deliver("ben", "two");
    await scene.taken(server);
    assert.deepEqual(scene.bodies(), ["one", "two"]);
    await scene.lookTimes(MANY_LOOKS);
    finish();
    await scene.pi.until("a second request", () => scene.pi.requests.length === 2);
    await scene.pi.finishAnswer();
    await settled;
    await scene.lookTimes(MANY_LOOKS);
    assert.equal(scene.pi.requests.length, 2);

    server.deliver("anna", "three");
    await scene.pi.until("a request with the next message", () => scene.pi.requests.length === 3);
    assert.deepEqual(scene.bodies(), ["one", "two", "three"]);
  });
}

test("a message that arrives while an interrupted run's end is handled is shown once and wakes the session", async (t) => {
  const scene = await Scene.of(t);
  const finish = handleTheNextEndSlowly(scene);
  const server = await scene.connected();
  scene.pi.startTurn("build it");

  const settled = scene.pi.settle(true);
  server.deliver("anna", "one");
  await scene.taken(server);
  finish();
  await scene.pi.until("a second request", () => scene.pi.requests.length === 2);
  await scene.pi.finishAnswer();
  await settled;

  assert.equal(scene.pi.requests.length, 2);
  assert.deepEqual(scene.bodies(), ["one"]);
});

test("a turn a message started and a person stopped before the model was asked is not started again", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  let begin = () => {};
  const begun = new Promise<void>((resolve) => (begin = resolve));
  let prepare = () => {};
  const prepared = new Promise<void>((resolve) => (prepare = resolve));
  scene.pi.api.on("before_agent_start", () => {
    begin();
    return prepared;
  });
  scene.pi.failsTheNextRun = true;

  server.deliver("anna", "one");
  await begun;
  await scene.pi.settle(true);
  prepare();
  await scene.lookTimes(MANY_LOOKS);
  scene.pi.compact(true);
  scene.pi.compact(false);
  await scene.look();

  assert.deepEqual(scene.bodies(), ["one"]);
  assert.deepEqual(scene.pi.requests, []);
});

test("messages behind a prompt typed while a run's end is handled reach the model with it, and no run of their own follows", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  const finish = handleTheNextEndSlowly(scene);
  scene.pi.startTurn("build it");

  const settled = scene.pi.settle(false);
  scene.pi.startTurn("and test it");
  server.deliver("anna", "one");
  server.deliver("anna", "two");
  await scene.taken(server);
  finish();
  await scene.pi.until("the prompt's request", () => scene.pi.requests.length === 2);
  await scene.pi.finishAnswer();
  await settled;
  await scene.lookTimes(MANY_LOOKS);

  assert.deepEqual(scene.bodies(), ["one", "two"]);
  assert.equal(scene.pi.requests.length, 2);
  assert.equal(scene.pi.requests[1]!.at(-1), "and test it");
});

test("a person who stops a prompt behind which a wake waits gets no turn afterwards", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  const finish = handleTheNextEndSlowly(scene);
  scene.pi.startTurn("build it");
  const settled = scene.pi.settle(false);
  scene.pi.startTurn("and test it");
  server.deliver("anna", "one");
  await scene.taken(server);
  finish();
  await scene.pi.until("the prompt's request", () => scene.pi.requests.length === 2);

  server.deliver("anna", "two");
  await scene.taken(server);
  await scene.pi.escape();
  await settled;
  await scene.lookTimes(MANY_LOOKS);

  assert.deepEqual(scene.bodies(), ["one", "two"]);
  assert.equal(scene.pi.requests.length, 2);
});

/** Has another extension take each prompt a person types from now on until the returned function is called. */
function prepareThePromptsSlowly(scene: Scene): () => void {
  let prepare = () => {};
  const prepared = new Promise<undefined>((resolve) => (prepare = () => resolve(undefined)));
  scene.pi.api.on("input", ({ source }) => (source === "interactive" ? prepared : undefined));
  return () => prepare();
}

test("a prompt that takes long to prepare is not refused for a message behind it, which is shown once and reaches the model with it", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  const prepare = prepareThePromptsSlowly(scene);
  const finish = handleTheNextEndSlowly(scene);
  scene.pi.startTurn("build it");
  const settled = scene.pi.settle(false);
  scene.pi.startTurn("and test it");
  server.deliver("anna", "one");
  await scene.taken(server);

  finish();
  await scene.lookTimes(MANY_LOOKS);
  assert.equal(scene.pi.requests.length, 1);
  prepare();
  await scene.pi.until("the prompt's request", () => scene.pi.requests.length === 2);
  await scene.pi.finishAnswer();
  await settled;

  assert.deepEqual(scene.bodies(), ["one"]);
  assert.equal(scene.pi.requests.length, 2);
  assert.equal(scene.pi.requests[1]!.at(-1), "and test it");
});

test("nothing of the extension's own passes as a person's input, whatever another extension makes of inputs", async (t) => {
  const scene = await Scene.of(t);
  scene.pi.api.on("input", ({ text }) => ({ action: "transform", text: `[03:00] ${text}` }));
  const server = await scene.connected();
  const finish = handleTheNextEndSlowly(scene);
  scene.pi.startTurn("build it");
  const settled = scene.pi.settle(false);

  server.deliver("anna", "The build is green.");
  await scene.taken(server);
  await scene.lookTimes(MANY_LOOKS);
  finish();
  await scene.pi.until("a second request", () => scene.pi.requests.length === 2);
  await scene.pi.finishAnswer();
  await settled;

  assert.deepEqual(scene.pi.requests, [["build it"], [FROM_ANNA, WAKE]]);
});

/** Has pi put off a prompt and, behind it, the wake for messages of anna's, and drop both as it refuses the prompt. */
async function dropWhatWasPutOff(scene: Scene, server: StandInServer, bodies: readonly string[], compactionEnds: "done" | "failed"): Promise<void> {
  const finish = handleTheNextEndSlowly(scene);
  scene.pi.startTurn("build it");
  const settled = scene.pi.settle(false);
  scene.pi.startTurn("and test it");
  for (const body of bodies) server.deliver("anna", body);
  await scene.taken(server);
  scene.pi.compact(true);
  finish();
  await settled;
  scene.pi.compact(false, compactionEnds);
}

for (const compactionEnds of ["done", "failed"] as const) {
  test(`a wake that pi put off and then dropped is repeated at the next look, the compaction ${compactionEnds}, and the messages are shown once, in their order`, async (t) => {
    const scene = await Scene.of(t);
    const server = await scene.connected();
    await dropWhatWasPutOff(scene, server, ["one", "two"], compactionEnds);
    assert.deepEqual(scene.bodies(), ["one", "two"]);
    assert.equal(scene.pi.requests.length, 1);

    await scene.look();
    await scene.pi.until("a second request", () => scene.pi.requests.length === 2);
    await scene.pi.finishAnswer();
    await scene.look();
    server.deliver("anna", "three");
    await scene.pi.until("a request with the next message", () => scene.pi.requests.length === 3);

    assert.deepEqual(scene.bodies(), ["one", "two", "three"]);
  });
}

test("messages behind a run's end that is still handled are kept once, whether the session reloads or is left", async (t) => {
  for (const [reason, runsWhatItHolds] of [["reload", true], ["new", false]] as const) {
    const scene = await Scene.of(t);
    const server = await scene.connected();
    const finish = handleTheNextEndSlowly(scene);
    scene.pi.startTurn("build it");
    const settled = scene.pi.settle(false);
    server.deliver("anna", "one");
    server.deliver("anna", "two");
    await scene.taken(server);

    await scene.pi.fire("session_shutdown", { reason });
    if (runsWhatItHolds) {
      finish();
      await scene.pi.until("a second request", () => scene.pi.requests.length === 2);
      await scene.pi.settle(false);
      await settled;
    }

    assert.deepEqual(scene.bodies(), ["one", "two"], reason);
  }
});

for (const reason of ["new", "resume", "fork", "reload", "quit"]) {
  test(`a message during a compaction as its session ends by ${reason} is kept in it without a turn`, async (t) => {
    const scene = await Scene.of(t);
    const server = await scene.connected();
    scene.pi.compact(true);
    server.deliver("anna", "one");
    server.deliver("ben", "two");
    await scene.taken(server);
    scene.pi.compact(false);

    await scene.pi.fire("session_shutdown", { reason });

    assert.deepEqual(scene.bodies(), ["one", "two"]);
    assert.deepEqual(scene.pi.requests, []);
  });
}

test("a message during a turn in which pi is ended is kept, though pi 1.2.0 ends without ending the turn", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.startTurn("build it");
  server.deliver("anna", "one");
  await scene.taken(server);
  scene.onPause = () => {
    if (scene.pi.isToldToAbort && scene.time === 1_000) void scene.pi.escape();
  };

  await scene.pi.fire("session_shutdown", { reason: "quit" });

  assert.deepEqual(scene.bodies(), ["one"]);
});

test("a turn goes on through a reload", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.startTurn("build it");
  server.deliver("anna", "one");
  await scene.taken(server);
  await server.end();

  await scene.reload();
  assert.equal(scene.pi.isToldToAbort, false);
  assert.deepEqual(scene.bodies(), []);
  await scene.pi.finishTools();

  assert.deepEqual(scene.bodies(), ["one"]);
  assert.equal(scene.pi.requests.length, 2);
});
