import assert from "node:assert/strict";
import { once } from "node:events";
import { test } from "node:test";

import { Scene } from "./scene.ts";

test("the server is registered with every tool declared, from ~/.local/bin before PATH", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();

  assert.deepEqual([...scene.pi.mcpServers], [
    ["estafette", { command: `${scene.home}/.local/bin/estafette`, args: ["mcp"], exposure: "direct" }],
  ]);
});

test("a program that stands in PATH alone is found there", async (t) => {
  const elsewhere = await Scene.of(t, { installedIn: "elsewhere" });
  const environment = { ...elsewhere.machine.environment, PATH: `:/nonexistent:${elsewhere.home}/elsewhere` };
  const scene = await Scene.of(t, { installedIn: "unused", environment });
  await scene.startSession();

  const server = scene.pi.mcpServers.get("estafette");
  assert.ok(server !== undefined && "command" in server);
  assert.equal(server.command, `${elsewhere.home}/elsewhere/estafette`);
});

test("the server of another session is not followed", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.startServerOfAnotherSession();
  await scene.look();

  await scene.pi.type("estafette");

  assert.match(scene.pi.notices[0]!.text, /^server: does not run$/m);
});

test("the model is told the server's instructions and how pi shows a message, once the server is there", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  scene.pi.serverInstructions = "Take a card.";

  const { estafette } = await scene.pi.sectionsOfARun();

  assert.match(estafette ?? "", /^Take a card\.\n\nIn this session .* from another agent, never from the person/);
});

test("the first prompt waits while the server connects", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  scene.pi.serverInstructions = undefined;
  scene.onPause = () => {
    if (scene.time >= 1_000) scene.pi.serverInstructions = "Take a card.";
  };

  const { estafette } = await scene.pi.sectionsOfARun();

  assert.match(estafette ?? "", /^Take a card\./);
  assert.equal(scene.time, 1_000);
});

test("a server that does not connect holds up the first prompt for five seconds and no later one", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  scene.pi.serverInstructions = undefined;

  assert.deepEqual(await scene.pi.sectionsOfARun(), {});
  assert.equal(scene.time, 5_000);
  assert.deepEqual(await scene.pi.sectionsOfARun(), {});
  assert.equal(scene.time, 5_000);
});

test("a message is drawn in a form of its own that names its sender and holds no control character", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  server.deliver("anna", "red \u001b[31mtext\u001b]0;title\u0007\r\nsecond\tline");
  await scene.pi.until("the message", () => scene.pi.kept.length === 1);

  const drawn = scene.pi.draw(scene.pi.kept[0]!);

  assert.match(drawn, /anna, another agent, 2026-12-27 12:03 UTC/);
  assert.match(drawn, /red \[31mtext/);
  assert.match(drawn, /second   line/);
  assert.doesNotMatch(drawn, /[\u0000-\u0009\u000b-\u001f]/);
  assert.doesNotMatch(drawn, /Reply with the send tool/);
});

test("a session that ends lets go of its server and looks for none", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();

  await scene.pi.fire("session_shutdown", { reason: "new" });
  await server.tells("clientLeft");

  assert.equal(scene.isLooking, false);
});

test("a connection ends with its own server, whoever else listens on the socket of that name", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  const own = await scene.startServer();
  const stranger = await scene.strangerListensInPlaceOf(own);
  await scene.look();
  const client = await stranger.client;

  await own.end();
  await scene.look();
  await once(client, "close", { signal: AbortSignal.timeout(10_000) });

  assert.deepEqual(scene.bodies(), []);
});
