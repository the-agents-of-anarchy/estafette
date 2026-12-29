import assert from "node:assert/strict";
import { access, readFile } from "node:fs/promises";
import { test, type TestContext } from "node:test";

import { endOfProcess, undefinedAt, within } from "./bounded.ts";
import { DOES_AS_THE_STAND_IN, HELP_THAT_NAMES_NO_KEY, Scene } from "./scene.ts";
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

const HOW_TO_INSTALL =
  "the line that installs it is `curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh`, and `/reload` must follow it.";
const OLDER_THAN_HANDED_KEYS = `estafette is installed but older than handed keys: it would pass over the key in \`ESTAFETTE_KEY\` and make this session another member, so this extension did not start it. A newer one is needed; ${HOW_TO_INSTALL}`;
const UNKNOWN_TO_TAKE_A_KEY = `estafette gave no answer to \`estafette help mcp\`: it may be older than handed keys, pass over the key in \`ESTAFETTE_KEY\` and make this session another member, so this extension did not start it. \`/reload\` asks it again; where that does not help, ${HOW_TO_INSTALL}`;

const PERSONS_SERVER_HAS_THE_KEY =
  "A server that you registered yourself runs here and has the key too: where its program is older than handed keys, it can make this session another member. Have its command start a newer one, or take it out by `pi mcp remove` and the name you gave it; `/reload` must follow.";

/** A machine whose program is older than the key handed to pi. */
async function sceneOfAnOlderProgram(t: TestContext): Promise<Scene> {
  const scene = await Scene.of(t, { variables: HANDED });
  await scene.estafetteDoes(DOES_AS_THE_STAND_IN, HELP_THAT_NAMES_NO_KEY);
  return scene;
}

test("a program whose help names no handed key is not started beside one, which the person is told at the start and by /estafette", async (t) => {
  const scene = await sceneOfAnOlderProgram(t);

  await scene.startSession();
  await scene.pi.type("estafette");

  const told = { text: OLDER_THAN_HANDED_KEYS, level: "warning" };
  assert.deepEqual([...scene.pi.mcpServers], []);
  assert.deepEqual(scene.pi.notices, [told, told]);
});

for (const [how, onHelp, whileAsked] of [
  ["fails at its help", `${DOES_AS_THE_STAND_IN}; exit 2`, () => {}],
  ["does not end its help", `${DOES_AS_THE_STAND_IN}; kill -STOP $$`, (scene: Scene) => scene.runOutOfPatience()],
] as const) {
  test(`a program that ${how} is not started beside a handed key, and the person is told that its age is not known`, async (t) => {
    const scene = await Scene.of(t, { variables: HANDED });
    await scene.estafetteDoes(DOES_AS_THE_STAND_IN, onHelp);

    const started = scene.startSession();
    whileAsked(scene);
    await within(EVENT_WITHIN_MS, "the session starts", () => started);
    await scene.pi.type("estafette");

    const told = { text: UNKNOWN_TO_TAKE_A_KEY, level: "warning" };
    assert.deepEqual([...scene.pi.mcpServers], []);
    assert.deepEqual(scene.pi.notices, [told, told]);
  });
}

test("beside a handed key and an older program, the messages of a server that the person registered by hand are shown", async (t) => {
  const scene = await sceneOfAnOlderProgram(t);
  await scene.startSession();
  const server = await scene.startServerThePersonRegistered();
  await scene.look();

  server.deliver("anna", "one");
  await scene.pi.until("the message", () => scene.bodies().length > 0);

  assert.deepEqual(scene.bodies(), ["one"]);
  assert.deepEqual([...scene.pi.mcpServers], []);
  assert.deepEqual(scene.warnings(), [OLDER_THAN_HANDED_KEYS]);
});

test("beside a handed key and an older program, the person is told of it at the start and of nothing that follows from it", async (t) => {
  const scene = await sceneOfAnOlderProgram(t);
  await scene.startSession();

  await scene.look();
  await scene.lookFor(LONGER_THAN_A_START_MS);
  await scene.lookFor(LONGER_THAN_A_START_MS);

  assert.deepEqual(scene.warnings(), [OLDER_THAN_HANDED_KEYS]);
});

test("beside a handed key and an older program, /estafette says that the server the person registered has the key too, before how its messages fare", async (t) => {
  const scene = await sceneOfAnOlderProgram(t);
  await scene.startSession();
  const server = await scene.startServerThePersonRegistered();
  await scene.look();

  await scene.pi.type("estafette");

  const { text = "", level } = scene.pi.notices.at(-1) ?? {};
  assert.ok(text.startsWith(`${OLDER_THAN_HANDED_KEYS}\n${PERSONS_SERVER_HAS_THE_KEY}\nprogram: `), text);
  assert.match(text, new RegExp(`\nserver: runs as process ${server.pid}\nmessages: shown as they arrive\n`));
  assert.equal(level, "warning");
});

test("beside a handed key and an older program, the person is told once their own server is gone", async (t) => {
  const scene = await sceneOfAnOlderProgram(t);
  await scene.startSession();
  const server = await scene.startServerThePersonRegistered();
  await scene.look();

  await server.end();
  await scene.look();
  await scene.lookFor(LONGER_THAN_A_START_MS);

  const [, gone = "", ...more] = scene.warnings();
  assert.match(gone, /^No message from other agents can be shown: the estafette server does not run\. /);
  assert.deepEqual(more, []);
  await scene.pi.type("estafette");
  assert.ok(scene.warnings().at(-1)!.startsWith(`${OLDER_THAN_HANDED_KEYS}\nprogram: `));
});

test("beside a handed key the program is asked for its help once, with pi's environment without that key", async (t) => {
  const scene = await Scene.of(t, { variables: HANDED });
  await scene.estafetteDoes(DOES_AS_THE_STAND_IN, `${WRITES_ITS_ENVIRONMENT}\necho asked >> "$0.asked"\n${DOES_AS_THE_STAND_IN}`);

  await scene.startSession();

  assert.equal(scene.pi.mcpServers.size, 1);
  assert.equal(await readFile(`${scene.home}/.local/bin/estafette.asked`, "utf8"), "asked\n");
  await wantAllButTheKey(scene, `${scene.home}/.local/bin/estafette.environment`);
});

for (const [what, key] of [["no key", undefined], ["an empty key", ""], ["a key of blanks alone", " \n"]] as const) {
  test(`beside ${what} an older program is asked nothing and started as before`, async (t) => {
    const scene = await Scene.of(t, { variables: { ESTAFETTE_KEY: key } });
    await scene.estafetteDoes(DOES_AS_THE_STAND_IN, `: > "$0.asked"; ${HELP_THAT_NAMES_NO_KEY}`);

    await scene.startSession();

    const program = `${scene.home}/.local/bin/estafette`;
    assert.deepEqual([...scene.pi.mcpServers], [["estafette", { command: program, args: ["mcp"], exposure: "direct" }]]);
    assert.deepEqual(scene.pi.notices, []);
    assert.equal(await access(`${program}.asked`).then(() => "asked", undefinedAt("ENOENT")), undefined);
  });
}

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
