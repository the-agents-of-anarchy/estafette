import assert from "node:assert/strict";
import { readFile, unlink } from "node:fs/promises";
import { test, type TestContext } from "node:test";

import { endOfProcess, within } from "./bounded.ts";
import { DOES_AS_THE_STAND_IN, HELP_OF_AN_OLDER_PROGRAM, linesOfTheExtension, Scene } from "./scene.ts";
import { EVENT_WITHIN_MS } from "./stand-in-pi.ts";
import { noKeeper, OLDER_THAN_HANDED_KEYS, OLDER_THAN_THE_EXTENSION, UNKNOWN_TO_TAKE_A_KEY } from "./told-of-a-program.ts";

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

const PERSONS_SERVER_HAS_THE_KEY =
  "A server that you registered yourself runs here and has the key too: where its program is older than handed keys, it can make this session another member. Have its command start a newer one, or take it out by `pi mcp remove` and the name you gave it; `/reload` must follow.";

/** The help of a program that is newer than handed keys and older than keepers. */
const HELP_THAT_NAMES_A_KEY_ALONE = "echo '      unless `ESTAFETTE_KEY` hands the key'";

/** Takes the keeper beside the program away. */
function takeTheKeeperAway({ home }: Scene): Promise<void> {
  return unlink(`${home}/.local/bin/estafette-keeper`);
}

/** Wants the program registered as the session's server, started with the keeper beside it and as no member. */
function wantStartedWithTheKeeper({ home, pi }: Scene): void {
  const directory = `${home}/.local/bin`;
  assert.deepEqual([...pi.mcpServers], [["estafette", { command: `${directory}/estafette`, args: ["mcp", "--keeper", `${directory}/estafette-keeper`], exposure: "direct" }]]);
}

/** A machine whose program is older than the key handed to pi. */
async function sceneOfAnOlderProgram(t: TestContext): Promise<Scene> {
  const scene = await Scene.of(t, { variables: HANDED });
  await scene.estafetteDoes(DOES_AS_THE_STAND_IN, HELP_OF_AN_OLDER_PROGRAM);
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

/** Wants no server beside the handed key, and the person told at the start and by /estafette that the program's age is not known. */
async function wantToldOfAnUnknownAge({ pi }: Scene): Promise<void> {
  await pi.type("estafette");

  const told = { text: UNKNOWN_TO_TAKE_A_KEY, level: "warning" };
  assert.deepEqual([...pi.mcpServers], []);
  assert.deepEqual(pi.notices, [told, told]);
}

test("a program that fails at its help is not started beside a handed key, and the person is told that its age is not known", async (t) => {
  const scene = await Scene.of(t, { variables: HANDED });
  await scene.estafetteDoes(DOES_AS_THE_STAND_IN, `${DOES_AS_THE_STAND_IN}; exit 2`);

  await scene.startSession();

  await wantToldOfAnUnknownAge(scene);
});

test("a program that does not end its help is not started beside a handed key, and the person is told that its age is not known", async (t) => {
  const scene = await Scene.of(t, { variables: HANDED });
  const asked = await scene.leavesAChild("the help of estafette", "wait", DOES_AS_THE_STAND_IN);

  const started = scene.startSession();
  await asked();
  scene.runOutOfPatience();
  await within(EVENT_WITHIN_MS, "the session starts", () => started);

  await wantToldOfAnUnknownAge(scene);
});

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
  test(`beside ${what} a program that fails at its help is started with the keeper all the same`, async (t) => {
    const scene = await Scene.of(t, { variables: { ESTAFETTE_KEY: key } });
    await scene.estafetteDoes(DOES_AS_THE_STAND_IN, "exit 2");

    await scene.startSession();

    wantStartedWithTheKeeper(scene);
    assert.deepEqual(scene.pi.notices, []);
  });
}

test("a session handed both its key and its network has its server started with the keeper all the same", async (t) => {
  const scene = await Scene.of(t, { variables: HANDED });

  await scene.startSession();

  wantStartedWithTheKeeper(scene);
});

for (const [what, variables, installed, told] of [
  ["a program that takes a key and no keeper", HANDED, (scene: Scene) => scene.estafetteDoes(DOES_AS_THE_STAND_IN, HELP_THAT_NAMES_A_KEY_ALONE), () => OLDER_THAN_THE_EXTENSION],
  ["and no invitation a program with no keeper beside it", { ESTAFETTE_KEY: HANDED.ESTAFETTE_KEY }, takeTheKeeperAway, noKeeper],
  ["and an invitation of blanks alone a program with no keeper beside it", { ...HANDED, ESTAFETTE_INVITATION: " \n" }, takeTheKeeperAway, noKeeper],
  [
    "and an invitation a program that takes a key and no keeper, with none beside it,",
    HANDED,
    async (scene: Scene) => {
      await scene.estafetteDoes(DOES_AS_THE_STAND_IN, HELP_THAT_NAMES_A_KEY_ALONE);
      await takeTheKeeperAway(scene);
    },
    () => OLDER_THAN_THE_EXTENSION,
  ],
  [
    "a program older than handed keys with no keeper beside it",
    HANDED,
    async (scene: Scene) => {
      await scene.estafetteDoes(DOES_AS_THE_STAND_IN, HELP_OF_AN_OLDER_PROGRAM);
      await takeTheKeeperAway(scene);
    },
    () => OLDER_THAN_HANDED_KEYS,
  ],
] as const) {
  test(`beside a handed key ${what} is not started, and /estafette says why and that the server the person registered has the key too`, async (t) => {
    const scene = await Scene.of(t, { variables });
    await installed(scene);
    await scene.startSession();
    const server = await scene.startServerThePersonRegistered();
    await scene.look();

    await scene.pi.type("estafette");

    assert.deepEqual([...scene.pi.mcpServers], []);
    assert.deepEqual(scene.warnings(), [told(scene), [told(scene), PERSONS_SERVER_HAS_THE_KEY, ...linesOfTheExtension(scene, server)].join("\n")]);
  });
}

test("a session handed both its key and its network has its server started without a keeper where none stands beside the program, and nothing is said of it", async (t) => {
  const scene = await Scene.of(t, { variables: HANDED });
  await takeTheKeeperAway(scene);

  const server = await scene.connected();
  await scene.lookFor(LONGER_THAN_A_START_MS);

  assert.deepEqual(await server.tells("handed"), {});
  assert.deepEqual(scene.pi.notices, []);
  await scene.pi.type("estafette");
  assert.deepEqual(scene.pi.notices, [{ level: "info", text: linesOfTheExtension(scene, server).join("\n") }]);
});

test("beside an invitation and no key a program with no keeper beside it is not started, which the person is told at the start and by /estafette", async (t) => {
  const scene = await Scene.of(t, { variables: { ESTAFETTE_INVITATION: HANDED.ESTAFETTE_INVITATION } });
  await takeTheKeeperAway(scene);

  await scene.startSession();
  await scene.pi.type("estafette");

  const told = { text: noKeeper(scene), level: "warning" };
  assert.deepEqual([...scene.pi.mcpServers], []);
  assert.deepEqual(scene.pi.notices, [told, told]);
});

test("the program asked its version is handed pi's environment without the member's key", async (t) => {
  const scene = await Scene.of(t, { variables: HANDED });
  await scene.estafetteDoes(`${WRITES_ITS_ENVIRONMENT}\necho "estafette 0.2.1"`);
  await scene.startSession();

  await scene.pi.type("estafette");

  assert.match(scene.pi.notices[0]!.text, /^program: estafette 0\.2\.1, at /);
  await wantAllButTheKey(scene, `${scene.home}/.local/bin/estafette.environment`);
});

test("the keeper asked for its doctor is handed pi's environment without the member's key", async (t) => {
  const scene = await Scene.of(t, { variables: HANDED });
  await scene.keeperDoes(`${WRITES_ITS_ENVIRONMENT}\necho "cards: ok"`);
  await scene.startSession();

  await scene.pi.type("estafette");

  await wantAllButTheKey(scene, `${scene.home}/.local/bin/estafette-keeper.environment`);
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
