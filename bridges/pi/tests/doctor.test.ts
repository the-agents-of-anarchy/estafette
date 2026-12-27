import assert from "node:assert/strict";
import { rename } from "node:fs/promises";
import { test } from "node:test";

import { Scene } from "./scene.ts";

const LONGER_THAN_A_START_MS = 10_001;
const LAST_TIME_OF_A_DATE = 8_640_000_000_000_000;

test("the eleventh message of a minute and a repeated body are left out, counted by /estafette and told once", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.startTurn("build it");

  for (let number = 1; number <= 11; number += 1) server.deliver("anna", `anna ${number}`);
  server.deliver("ben", "ben 1");
  server.deliver("ben", "ben 1");
  await scene.taken(server);
  scene.pass(60_000);
  server.deliver("anna", "anna 12");
  server.deliver("ben", "ben 1");
  await scene.taken(server);
  await scene.pi.finishTools();
  await scene.pi.type("estafette");

  assert.deepEqual(scene.bodies(), [
    ...Array.from({ length: 10 }, (_, index) => `anna ${index + 1}`),
    "ben 1",
    "anna 12",
    "ben 1",
  ]);
  const [told, report, ...more] = scene.pi.notices;
  assert.equal(
    told?.text,
    "estafette left out a message from anna: at most 10 a minute from one sender are shown, and no text twice within 30 seconds. The agent still finds it in its inbox, and /estafette counts what is left out.",
  );
  assert.equal(told?.level, "warning");
  assert.match(report?.text ?? "", /^left out: 2 by the limits /m);
  assert.deepEqual(more, []);
});

test("while all is well nothing is said unasked, and /estafette names program, server and messages", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  await scene.lookFor(LONGER_THAN_A_START_MS);
  assert.equal(scene.pi.notices.length, 0);

  await scene.pi.type("estafette");

  assert.deepEqual(scene.pi.notices, [
    {
      level: "info",
      text: [
        `program: estafette 0.2.1, at ${scene.home}/.local/bin/estafette`,
        `server: runs as process ${server.pid}`,
        "messages: shown as they arrive",
        "left out: 0 by the limits (at most 10 a minute from one sender are shown, and no text twice within 30 seconds)",
      ].join("\n"),
    },
  ]);
});

test("a server that is gone is told once as a warning, again after it was back, and by /estafette with what to do", async (t) => {
  const scene = await Scene.of(t);
  const gone = /^No message from other agents can be shown: the estafette server does not run\. `\/reload` starts a new server/;
  const first = await scene.connected();

  await first.end();
  await scene.look();
  assert.equal(scene.pi.notices.length, 0);
  await scene.lookFor(LONGER_THAN_A_START_MS);
  await scene.lookFor(LONGER_THAN_A_START_MS);
  assert.equal(scene.warnings().length, 1);
  assert.match(scene.warnings()[0]!, gone);
  await scene.pi.type("estafette");
  assert.match(scene.pi.notices.at(-1)!.text, /^server: does not run\nmessages: not shown\. `\/reload` starts a new server/m);
  assert.equal(scene.pi.notices.at(-1)!.level, "warning");

  const second = await scene.startServer();
  await scene.look();
  await second.end();
  await scene.lookFor(LONGER_THAN_A_START_MS);
  await scene.lookFor(LONGER_THAN_A_START_MS);
  assert.equal(scene.warnings().length, 3);
});

test("a server that ended and took its socket along is gone too", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();

  await server.end();
  await rename(scene.socketDirectory, `${scene.socketDirectory}-away`);
  await scene.look();
  await scene.pi.type("estafette");

  assert.match(scene.pi.notices[0]!.text, /^server: does not run$/m);
});

test("a server whose inbox refuses is told with the cause", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();

  await server.stopListening();
  await scene.look();
  await scene.lookFor(LONGER_THAN_A_START_MS);

  assert.equal(scene.warnings().length, 1);
  assert.match(scene.warnings()[0]!, new RegExp(`runs as process ${server.pid}, but its inbox gives no connection \\(connect E`));
});

test("a line that cannot be read as a message is told and counted, and what follows it is not lost", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();

  const lastReadable = { seq: 1, id: "last", from: "ben", body: "from the last day", sent_at: LAST_TIME_OF_A_DATE };
  server.writeRaw('{"seq": 1, "from": "anna"}\nnot json\n');
  server.writeRaw(`${JSON.stringify({ ...lastReadable, id: "past", sent_at: LAST_TIME_OF_A_DATE + 1 })}\n`);
  server.deliver("anna", "one");
  await scene.pi.until("the message after the lines", () => scene.bodies().length > 0);
  await scene.pi.type("estafette");

  assert.deepEqual(scene.bodies(), ["one"]);
  assert.equal(scene.warnings().length, 1);
  assert.match(scene.warnings()[0]!, /cannot be read by this version of the extension.*pi update --extensions/);
  assert.match(scene.pi.notices.at(-1)!.text, /^left out: 3 that this version cannot read; 0 by the limits /m);
});

test("without the program a person is told how to install it, at the start and by /estafette, and no server is registered", async (t) => {
  const scene = await Scene.of(t, { environment: { PATH: "/nonexistent" } });
  await scene.startSession();
  await scene.pi.type("estafette");

  const words =
    "estafette is not installed; the line that installs it is `curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh`, and `/reload` must follow it.";
  assert.deepEqual(scene.pi.notices, [
    { text: words, level: "warning" },
    { text: words, level: "warning" },
  ]);
  assert.equal(scene.pi.mcpServers.size, 0);
});

test("a pi below 1.2.0 is named with its update, at the start and by /estafette, and no server is registered", async (t) => {
  for (const [piVersion, served] of [["1.1.9", false], ["0.99.0", false], ["1.2.0", true], ["1.12.0", true], ["2.0.0", true]] as const) {
    const scene = await Scene.of(t, { piVersion });
    await scene.startSession();

    assert.equal(scene.pi.mcpServers.size, served ? 1 : 0, piVersion);
    assert.equal(scene.warnings().length, served ? 0 : 1, piVersion);
    if (served) continue;
    await scene.pi.type("estafette");
    assert.equal(scene.warnings().length, 2);
    for (const warning of scene.warnings()) {
      assert.match(warning, /^estafette needs pi 1\.2\.0 or newer/);
      assert.ok(warning.includes(`this is ${piVersion}`) && warning.includes("`pi update`"));
    }
  }
});

test("a session that ends during a look is told nothing any more", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.look();
  scene.pass(LONGER_THAN_A_START_MS);

  const look = scene.look();
  await scene.pi.fire("session_shutdown", { reason: "new" });
  await look;

  assert.equal(scene.pi.notices.length, 0);
});

test("a program that no longer runs is named by /estafette, with the line that installs it", async (t) => {
  const scene = await Scene.of(t);
  await scene.connected();
  await rename(`${scene.home}/.local/bin/estafette`, `${scene.home}/moved`);

  await scene.pi.type("estafette");

  const [{ text, level } = { text: "", level: "" }] = scene.pi.notices;
  assert.equal(level, "warning");
  assert.ok(text.startsWith(`program: does not run, at ${scene.home}/.local/bin/estafette; the line that installs it is \`curl `), text);
});

test("ten messages of a sender in any sixty seconds are shown, and an eleventh only once they are over", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.startTurn("build it");
  const deliver = async (body: string) => {
    server.deliver("anna", body);
    await scene.taken(server);
  };

  await deliver("the first");
  scene.pass(1);
  for (let number = 2; number <= 10; number += 1) await deliver(`number ${number}`);
  scene.pass(59_998);
  await deliver("a moment too early");
  scene.pass(1);
  await deliver("as the first is a minute old");
  await deliver("while the second is not");
  await scene.pi.finishTools();

  assert.deepEqual(scene.bodies().slice(9), ["number 10", "as the first is a minute old"]);
});

test("a body is shown again only thirty seconds after it last came, shown or not", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.startTurn("build it");
  const shownAfter: number[] = [];
  for (const pause of [0, 29_999, 29_999, 30_000]) {
    scene.pass(pause);
    server.deliver("anna", "still here");
    await scene.taken(server);
    await scene.pi.finishTools();
    shownAfter.push(scene.bodies().length);
  }

  assert.deepEqual(shownAfter, [1, 1, 1, 2]);
});

test("a session whose start pi tells twice, as pi 1.2.0 does without a terminal, is watched and warned once", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.pi.fire("session_start", { reason: "new" });
  await scene.look();
  await scene.lookFor(LONGER_THAN_A_START_MS);

  assert.equal(scene.warnings().length, 1);
});
