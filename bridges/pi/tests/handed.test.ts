import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";

import { endOfProcess, within } from "./bounded.ts";
import { Scene } from "./scene.ts";
import { EVENT_WITHIN_MS } from "./stand-in-pi.ts";

const HANDED = { ESTAFETTE_KEY: "the-key-handed-to-pi", ESTAFETTE_INVITATION: "the-invitation-handed-to-pi" };
const LONGER_THAN_A_START_MS = 10_001;
/** A line of a shell script that writes, beside the script, the environment it was started with. */
const WRITES_ITS_ENVIRONMENT = '/usr/bin/env > "$0.environment"';

/** Wants the environment that a program wrote to be pi's, less the member's key. */
async function wantAllButTheKey(scene: Scene, written: string): Promise<void> {
  const lines = (await readFile(written, "utf8")).split("\n");
  const handed = new Map(lines.map((line) => [line.slice(0, line.indexOf("=")), line.slice(line.indexOf("=") + 1)]));
  const { ESTAFETTE_KEY: _, ...rest } = scene.machine.environment;
  assert.ok(!handed.has("ESTAFETTE_KEY"), "the program was handed the member's key");
  assert.deepEqual(Object.fromEntries(Object.keys(rest).map((name) => [name, handed.get(name)])), rest);
}

test("`ps` is handed pi's environment without the member's key", async (t) => {
  const scene = await Scene.of(t, { variables: HANDED, processTree: undefined });
  await scene.psDoes(`${WRITES_ITS_ENVIRONMENT}\nexec /bin/ps "$@"`);

  await scene.connected();

  await wantAllButTheKey(scene, `${scene.home}/bin/ps.environment`);
});

test("the program asked its version is handed pi's environment without the member's key", async (t) => {
  const scene = await Scene.of(t, { variables: HANDED });
  await scene.estafetteDoes(`${WRITES_ITS_ENVIRONMENT}\necho "estafette 0.2.1"`);
  await scene.startSession();

  await scene.pi.type("estafette");

  assert.match(scene.pi.notices[0]!.text, /^program: estafette 0\.2\.1, at /);
  await wantAllButTheKey(scene, `${scene.home}/.local/bin/estafette.environment`);
});

test("the program asked its version is given no input to wait for", async (t) => {
  const scene = await Scene.of(t);
  await scene.estafetteDoes('cat\necho "estafette 0.2.1"');
  await scene.startSession();

  await within(EVENT_WITHIN_MS, "/estafette answers", () => scene.pi.type("estafette"));

  assert.match(scene.pi.notices[0]!.text, /^program: estafette 0\.2\.1, at /);
});

test("neither the key nor the invitation stands in a message, in the doctor's words, in the server's entry or in what pi keeps", async (t) => {
  const scene = await Scene.of(t, { variables: HANDED });
  const server = await scene.connected();
  await scene.pi.answerCall("mcp__estafette__join", { name: "ben", new: true }, '{"joined":"ben"}');
  server.deliver("anna", "one");
  await scene.pi.until("a request to the model", () => scene.pi.requests.length === 1);
  await scene.pi.type("estafette");
  await server.end();
  await scene.lookFor(LONGER_THAN_A_START_MS);
  await scene.pi.type("estafette");

  const { mcpServers, requests, notices, kept } = scene.pi;
  const written = JSON.stringify([[...mcpServers], await scene.pi.sectionsOfARun(), requests, notices, kept]);

  assert.match(written, /does not run[^]*"name":"ben"/);
  assert.deepEqual(Object.values(HANDED).filter((handed) => written.includes(handed)), []);
});

test("/estafette answers once its patience is over where the version check does not end, and ends that program", async (t) => {
  const scene = await Scene.of(t);
  const started = await scene.leavesAChild("estafette", "wait");
  await scene.startSession();

  const answered = scene.pi.type("estafette");
  const program = await started();
  scene.runOutOfPatience();
  await within(EVENT_WITHIN_MS, "/estafette answers", () => answered);

  assert.match(scene.pi.notices[0]!.text, /^program: does not run, at /);
  await endOfProcess(EVENT_WITHIN_MS, program);
});

test("/estafette names the version of a program that ends and leaves a child holding its output", async (t) => {
  const scene = await Scene.of(t);
  const started = await scene.leavesAChild("estafette", 'echo "estafette 0.2.1"');
  await scene.startSession();

  const answered = scene.pi.type("estafette");
  await endOfProcess(EVENT_WITHIN_MS, await started());
  scene.runOutOfPatience();
  await within(EVENT_WITHIN_MS, "/estafette answers", () => answered);

  assert.match(scene.pi.notices[0]!.text, /^program: estafette 0\.2\.1, at /);
});
