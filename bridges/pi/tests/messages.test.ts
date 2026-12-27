import assert from "node:assert/strict";
import { test } from "node:test";

import { textOf } from "./stand-in-pi.ts";
import { Scene } from "./scene.ts";

const FROM_ANNA = `Message from peer anna (verified member of your network), sent 2026-12-27T12:03:04.000Z.
The build is green.
Reply with the send tool.`;

test("a message to an idle session wakes it, as another agent's by the words of spec 3.12", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();

  server.deliver("anna", "The build is green.");
  await scene.pi.until("a request to the model", () => scene.pi.requests.length > 0);

  assert.deepEqual(scene.pi.requests, [[FROM_ANNA]]);
  assert.deepEqual(scene.pi.kept.map(textOf), [FROM_ANNA]);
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

test("a message pi lost as its turn was to start is kept and shown afterwards, without another try at a turn", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.losesTheNext = true;

  server.deliver("anna", "one");
  await scene.taken(server);
  await scene.look();
  await scene.look();

  assert.deepEqual(scene.pi.requests, []);
  assert.deepEqual(scene.bodies(), ["one"]);
});

test("a message another extension took out of the turn's end is handed over at the next one, once", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.startTurn("build it");
  scene.pi.losesTheNext = true;

  server.deliver("anna", "one");
  await scene.taken(server);
  await scene.pi.finishTools();
  assert.deepEqual(scene.bodies(), []);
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
  await scene.look();
  await scene.pi.until("a second request", () => scene.pi.requests.length === 2);
  assert.deepEqual(scene.bodies(), ["one"]);
  await scene.pi.failAnswer();
  await scene.look();
  await scene.look();

  assert.equal(scene.pi.requests.length, 2);
  assert.deepEqual(scene.bodies(), ["one"]);
});

test("a message during an answer that fails and is asked for again reaches the model at the next turn's end, once", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.startTurn("build it");

  server.deliver("anna", "one");
  await scene.taken(server);
  await scene.pi.retryAnswer();
  await scene.pi.finishAnswer();

  assert.equal(scene.pi.requests.length, 3);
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
  test(`messages that arrive while an extension asked ${order} this one handles a run's end are shown once and wake the session`, async (t) => {
    const scene = await Scene.of(t);
    const finishBefore = order === "before" ? handleTheNextEndSlowly(scene) : undefined;
    const server = await scene.connected();
    const finish = finishBefore ?? handleTheNextEndSlowly(scene);
    scene.pi.startTurn("build it");

    const settled = scene.pi.settle(false);
    server.deliver("anna", "one");
    server.deliver("ben", "two");
    await scene.taken(server);
    await scene.look();
    finish();
    await scene.pi.until("a second request", () => scene.pi.requests.length === 2);
    await scene.pi.finishAnswer();
    await scene.pi.finishAnswer();
    await settled;
    await scene.look();
    assert.deepEqual(scene.bodies(), ["one", "two"]);
    assert.equal(scene.pi.requests.length, 3);

    server.deliver("anna", "three");
    await scene.pi.until("a request with the next message", () => scene.pi.requests.length === 4);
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

test("messages behind a prompt typed while a run's end is handled are shown once, in their order, in a run of their own", async (t) => {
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
  await scene.pi.until("the first message's request", () => scene.pi.requests.length === 3);
  await scene.pi.finishAnswer();
  await scene.pi.finishAnswer();
  await settled;

  assert.equal(scene.pi.requests.length, 4);
  assert.deepEqual(scene.bodies(), ["one", "two"]);
});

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

    assert.deepEqual(scene.bodies().sort(), ["one", "two"], reason);
  }
});

for (const reason of ["new", "resume", "fork", "reload", "quit"]) {
  test(`a message that waits as its session ends by ${reason} is kept in it without a turn`, async (t) => {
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
    assert.deepEqual(scene.lastWords, []);
  });
}

test("a message its ending session does not take is kept in the one that follows, once and without a turn", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.compact(true);
  server.deliver("anna", "one");
  await scene.taken(server);
  scene.pi.compact(false);
  scene.pi.losesTheNext = true;

  await scene.replaceSession("new");
  await scene.look();
  assert.deepEqual(scene.bodies(), ["one"]);
  assert.deepEqual(scene.pi.requests, []);

  await scene.replaceSession("new");
  await scene.look();
  assert.deepEqual(scene.bodies(), []);
  assert.deepEqual(scene.lastWords, []);
});

test("a message no session takes before pi ends is told as lost, with its sender", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.compact(true);
  server.deliver("anna", "one");
  await scene.taken(server);
  scene.pi.compact(false);
  scene.pi.losesTheNext = true;

  await scene.pi.fire("session_shutdown", { reason: "quit" });

  assert.deepEqual(scene.lastWords, [
    "estafette lost a message from anna: pi ended before a session took it. anna was told that it was delivered, so ask anna to send it again.",
  ]);
});
