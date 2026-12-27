import assert from "node:assert/strict";
import { writeFile } from "node:fs/promises";
import { test } from "node:test";

import { Scene } from "./scene.ts";
import { StandInPi } from "./stand-in-pi.ts";

const JOIN = "mcp__estafette__join";

/** The parameters the session's server is started with. */
function serverParameters({ pi }: Scene): readonly string[] {
  const server = pi.mcpServers.get("estafette");
  assert.ok(server !== undefined && "command" in server);
  return server.args ?? [];
}

/** Has the agent call `join` of the session's server, started as the extension has pi start it. */
async function join(scene: Scene, input: object): Promise<void> {
  const server = await scene.startServer();
  const { answer, isError } = await server.join(input);
  await scene.pi.answerCall(JOIN, input, answer, { isError });
}

/** Writes a card into the person's home, and gives its path. */
async function cardIn({ home }: Scene, name: string): Promise<string> {
  const path = `${home}/${name}.card.md`;
  await writeFile(path, `# ${name}\n`);
  return path;
}

test("a session that joined is reloaded under the name it joined under", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  assert.deepEqual(serverParameters(scene), ["mcp"]);
  await scene.pi.answerCall(JOIN, { name: "ben" }, '{"joined":"ben"}');

  await scene.reload();

  assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben"]);
});

for (const [ending, answer, isError] of [
  ["was refused", '{"code":"name_unknown","message":"No card here is named ben."}', true],
  ["gives what is no answer of estafette's", "ben", false],
  ["gives no name", '{"code":"joined"}', false],
] as const) {
  test(`a join that ${ending} leaves the name the session had`, async (t) => {
    const scene = await Scene.of(t);
    await scene.startSession();
    await scene.pi.answerCall(JOIN, { name: "anna" }, '{"joined":"anna"}');
    await scene.pi.answerCall(JOIN, { name: "ben" }, answer, { isError });

    await scene.reload();

    assert.deepEqual(serverParameters(scene), ["mcp", "--name", "anna"]);
  });
}

test("another tool's answer keeps no name", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.pi.answerCall("mcp__estafette-test__join", { name: "ben" }, '{"joined":"ben"}');

  await scene.reload();

  assert.deepEqual(serverParameters(scene), ["mcp"]);
});

test("a session forked from another beside it takes no name, and keeps its own once it has joined", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.pi.answerCall(JOIN, { name: "ben" }, '{"joined":"ben"}');

  await scene.startSessionIn(new StandInPi({ copiedFrom: scene.pi }));
  assert.deepEqual(serverParameters(scene), ["mcp"]);

  await scene.pi.answerCall(JOIN, { name: "anna" }, '{"joined":"anna"}');
  await scene.reload();
  assert.deepEqual(serverParameters(scene), ["mcp", "--name", "anna"]);
});

for (const [reason, successor] of [
  ["new", () => new StandInPi()],
  ["fork", (replaced: StandInPi) => new StandInPi({ copiedFrom: replaced })],
] as const) {
  test(`the name goes on with the window over /${reason}, again and again, and stays the name of the session left`, async (t) => {
    const scene = await Scene.of(t);
    const first = scene.pi;
    await scene.startSession();
    await scene.pi.answerCall(JOIN, { name: "ben" }, '{"joined":"ben"}');

    await scene.replaceSession(reason, successor(scene.pi));
    assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben"]);
    await scene.replaceSession(reason, successor(scene.pi));
    assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben"]);
    await scene.reload();
    assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben"]);

    await scene.replaceSession("resume", first);
    assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben"]);
  });
}

test("the name goes on over /new in a pi that keeps no session file, and to that one session alone", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSessionIn(new StandInPi({ isInMemory: true }));
  await scene.pi.answerCall(JOIN, { name: "ben" }, '{"joined":"ben"}');

  await scene.replaceSession("new", new StandInPi({ isInMemory: true }));
  assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben"]);

  await scene.startSessionIn(new StandInPi({ isInMemory: true }));
  assert.deepEqual(serverParameters(scene), ["mcp"]);
});

test("a session that is resumed has its own name or none, whatever the one it replaces was called", async (t) => {
  const scene = await Scene.of(t);
  const ben = scene.pi;
  await scene.startSession();
  await scene.pi.answerCall(JOIN, { name: "ben" }, '{"joined":"ben"}');

  await scene.replaceSession("resume", new StandInPi());
  assert.deepEqual(serverParameters(scene), ["mcp"]);
  await scene.pi.answerCall(JOIN, { name: "anna" }, '{"joined":"anna"}');
  await scene.replaceSession("resume", ben);
  assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben"]);
});

test("a session without a name leaves none over /new", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();

  await scene.replaceSession("new");

  assert.deepEqual(serverParameters(scene), ["mcp"]);
});

test("a session that joined under another name after a restart has the later one", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.pi.answerCall(JOIN, { name: "ben" }, '{"joined":"ben"}');
  await scene.reload();
  await scene.pi.answerCall(JOIN, { name: "anna" }, '{"joined":"anna"}');

  await scene.reload();

  assert.deepEqual(serverParameters(scene), ["mcp", "--name", "anna"]);
});

test("an entry of another extension in the session is passed over", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.pi.answerCall(JOIN, { name: "ben" }, '{"joined":"ben"}');
  scene.pi.api.appendEntry("another-extension");

  await scene.reload();

  assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben"]);
});

test("a session that the others know by another name keeps the one it asked for, which is its card's", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.pi.answerCall(JOIN, { name: "anna" }, '{"joined":"anna-2","note":"another anna is here, so the others know you as anna-2; join again as anna"}');

  await scene.reload();

  assert.deepEqual(serverParameters(scene), ["mcp", "--name", "anna"]);
});

test("a session that went back in the tree before its join keeps its name", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.pi.prompt("build it");
  await scene.pi.answerCall(JOIN, { name: "ben" }, '{"joined":"ben"}');
  await scene.pi.finishAnswer();
  const arrive = await scene.pi.moveInTree();
  await arrive("moved");

  await scene.reload();

  assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben"]);
});

test("the server of a session that joined with a card is handed the name and the card at the next start", async (t) => {
  const scene = await Scene.of(t);
  const card = await cardIn(scene, "ben");
  await scene.startSession();
  await join(scene, { name: "ben", card });

  await scene.reload();

  const server = await scene.startServer();
  assert.deepEqual(await server.tells("handed"), { name: "ben", card });
});
