import assert from "node:assert/strict";
import { access, rename, writeFile } from "node:fs/promises";
import { test } from "node:test";

import { endOfProcess, makePipe, undefinedAt, until, within, writeIntoPipe } from "./bounded.ts";
import { linesOfTheExtension, Scene } from "./scene.ts";
import { EVENT_WITHIN_MS } from "./stand-in-pi.ts";

const LONGER_THAN_A_START_MS = 10_001;
const LAST_TIME_OF_A_DATE = 8_640_000_000_000_000;

test("the eleventh message of a minute and a repeated body are left out, counted by /estafette and told once", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  await scene.pi.prompt("build it");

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
  const [told, report, ...more] = scene.pi.onScreen;
  assert.equal(
    told?.text,
    "estafette left out a message from anna: at most 10 a minute from one sender are shown, and no text twice within 30 seconds. The agent still finds it in its inbox, and /estafette counts what is left out.",
  );
  assert.equal(told?.level, "warning");
  assert.match(report?.text ?? "", /^left out: 2 by the limits /m);
  assert.deepEqual(more, []);
});

test("while all is well nothing is said unasked, and /estafette names program, server and messages and then shows what the keeper's doctor tells", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  await scene.lookFor(LONGER_THAN_A_START_MS);
  assert.equal(scene.pi.notices.length, 0);

  await scene.pi.type("estafette");

  assert.deepEqual(scene.pi.onScreen, [
    {
      level: "info",
      text: [...linesOfTheExtension(scene, server), "cards: ok"].join("\n"),
    },
  ]);
});

test("a doctor of the keeper that passes beside a dead host is shown with that host named, and all is well", async (t) => {
  const scene = await Scene.of(t);
  const relays = "relays\tpass\trelays answering: 1 of 2; https://gone.example/ does not answer within 5s";
  await scene.keeperDoes(`echo '${relays}'`);
  const server = await scene.connected();

  await scene.pi.type("estafette");

  assert.deepEqual(scene.pi.onScreen, [{ level: "info", text: [...linesOfTheExtension(scene, server), relays].join("\n") }]);
});

test("/estafette shows the extension's own lines while the keeper's doctor still looks, and the doctor's behind them once it has told them", async (t) => {
  const scene = await Scene.of(t);
  const pipe = `${scene.home}/doctor`;
  await makePipe(EVENT_WITHIN_MS, pipe);
  await scene.keeperDoes(`cat "${pipe}"`);
  const server = await scene.connected();

  const answered = scene.pi.type("estafette");
  await scene.pi.until("the extension's own lines", () => scene.pi.notices.length === 1);
  assert.deepEqual(scene.pi.onScreen, [{ level: "info", text: linesOfTheExtension(scene, server).join("\n") }]);
  await writeIntoPipe(EVENT_WITHIN_MS, "the keeper's doctor reads its pipe", pipe, "cards: ok\n");
  await within(EVENT_WITHIN_MS, "/estafette is over", () => answered);

  assert.deepEqual(scene.pi.onScreen, [{ level: "info", text: [...linesOfTheExtension(scene, server), "cards: ok"].join("\n") }]);
});

test("a session that is left while the keeper's doctor still looks is told nothing of it", async (t) => {
  const scene = await Scene.of(t);
  const pipe = `${scene.home}/doctor`;
  await makePipe(EVENT_WITHIN_MS, pipe);
  await scene.keeperDoes(`cat "${pipe}"`);
  await scene.connected();
  const left = scene.pi;
  const answered = left.type("estafette");
  await left.until("the extension's own lines", () => left.notices.length === 1);

  await scene.replaceSession("new");
  await writeIntoPipe(EVENT_WITHIN_MS, "the keeper's doctor reads its pipe", pipe, "cards: ok\n");
  await within(EVENT_WITHIN_MS, "/estafette is over", () => answered);

  assert.equal(left.notices.length, 1);
  assert.deepEqual(scene.pi.notices, []);
});

/** The lines that the keeper's doctor gives where it fails, which `/estafette` tells behind those of the extension, and the level they are told at. */
async function keepersLines(scene: Scene): Promise<{ readonly lines: string[]; readonly level: string | undefined }> {
  await scene.pi.type("estafette");
  const { text, level } = scene.pi.notices.at(-1)!;
  return { lines: text.split("\n"), level };
}

test("what a failing doctor of the keeper printed and said is shown, and the whole is a warning", async (t) => {
  const scene = await Scene.of(t);
  await scene.keeperDoes("echo 'sidecars: fail'; echo 'cards: ok'; echo 'The programs could not be run.' >&2; exit 3");
  await scene.connected();

  assert.deepEqual(await keepersLines(scene), { lines: ["sidecars: fail", "cards: ok", "The programs could not be run."], level: "warning" });
});

/** What `/estafette` says of a keeper's doctor that gave no word, or was not over in time. */
function ofTheKeepersDoctor({ home }: Scene, ending: "told nothing" | "did not end in time"): string {
  return `keeper: \`ESTAFETTE_NETWORK=local estafette-keeper doctor\` ${ending}, at ${home}/.local/bin/estafette-keeper`;
}

test("a doctor of the keeper that fails without a word is told as that, and the whole is a warning", async (t) => {
  const scene = await Scene.of(t);
  await scene.keeperDoes("exit 1");
  await scene.connected();

  assert.deepEqual(await keepersLines(scene), { lines: [ofTheKeepersDoctor(scene, "told nothing")], level: "warning" });
});

test("a keeper that cannot be executed is told as one that told nothing", async (t) => {
  const scene = await Scene.of(t);
  await writeFile(`${scene.home}/.local/bin/estafette-keeper`, "");
  await scene.connected();

  assert.deepEqual(await keepersLines(scene), { lines: [ofTheKeepersDoctor(scene, "told nothing")], level: "warning" });
});

for (const [how, content, words] of [
  ["ends well without a word", "#!/bin/sh\nexit 0\n", undefined],
  ["cannot be started for want of its interpreter", "#!/nonexistent\n", undefined],
  ["ends well with a word on standard error alone", "#!/bin/sh\necho 'no network is kept here' >&2\n", "no network is kept here"],
  ["fails with a word on standard error alone", "#!/bin/sh\necho 'no network is kept here' >&2\nexit 1\n", "no network is kept here"],
] as const) {
  test(`a doctor of the keeper that ${how} is told as ${words === undefined ? "one that told nothing" : "that word"}, and the whole is a warning`, async (t) => {
    const scene = await Scene.of(t);
    await writeFile(`${scene.home}/.local/bin/estafette-keeper`, content);
    await scene.connected();

    assert.deepEqual(await keepersLines(scene), { lines: [words ?? ofTheKeepersDoctor(scene, "told nothing")], level: "warning" });
  });
}

test("a doctor of the keeper that does not end is given up once the patience is over, and ended", async (t) => {
  const scene = await Scene.of(t);
  const started = await scene.leavesAChild("estafette-keeper", "wait");
  await scene.connected();

  const answered = keepersLines(scene);
  const keeper = await started();
  scene.runOutOfPatience();

  assert.deepEqual(await within(EVENT_WITHIN_MS, "/estafette answers", () => answered), {
    lines: [ofTheKeepersDoctor(scene, "did not end in time")],
    level: "warning",
  });
  await endOfProcess(EVENT_WITHIN_MS, keeper);
});

test("what a doctor of the keeper printed before it was given up stands above the word that it did not end", async (t) => {
  const scene = await Scene.of(t);
  const started = await scene.leavesAChild("estafette-keeper", 'echo "config: pass"; : > "$0.printed"; wait');
  await scene.connected();

  const answered = keepersLines(scene);
  await started();
  await until(EVENT_WITHIN_MS, "the keeper has printed a row", () =>
    access(`${scene.home}/.local/bin/estafette-keeper.printed`).then(() => true, undefinedAt("ENOENT")),
  );
  scene.runOutOfPatience();

  assert.deepEqual((await within(EVENT_WITHIN_MS, "/estafette answers", () => answered)).lines, [
    "config: pass",
    ofTheKeepersDoctor(scene, "did not end in time"),
  ]);
});

const TAKE_OUT_THE_SERVER_OF_A_NETWORK = "A server that was registered by hand with a network's name no longer starts; `pi mcp remove estafette`, then `/reload`.";

test("whoever's server never comes up is told, unasked and by /estafette, to take out one registered by hand with a network's name", async (t) => {
  const scene = await Scene.of(t);
  scene.pi.serverInstructions = undefined;
  await scene.startSession();
  await scene.lookFor(LONGER_THAN_A_START_MS);
  await scene.lookFor(LONGER_THAN_A_START_MS);

  await scene.pi.type("estafette");

  assert.ok(scene.warnings()[0]?.endsWith(` ${TAKE_OUT_THE_SERVER_OF_A_NETWORK}`), scene.warnings()[0]);
  const messages = scene.pi.lastReport.text.split("\n").find((line) => line.startsWith("messages: "));
  assert.ok(messages?.endsWith(` ${TAKE_OUT_THE_SERVER_OF_A_NETWORK}`), messages);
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
  assert.match(scene.pi.lastReport.text, /^server: does not run\nmessages: not shown\. `\/reload` starts a new server, which takes back the name this session had, unless you registered the server yourself without `--name`: then the agent has to join again\. A server that was registered by hand/m);
  assert.equal(scene.pi.lastReport.level, "warning");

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

for (const [how, script] of [
  ["ends well without a word", "exit 0"],
  ["says its version on standard error alone", "echo 'estafette 0.2.1' >&2"],
] as const) {
  test(`a program asked its version that ${how} is told of as one that does not run`, async (t) => {
    const scene = await Scene.of(t);
    await scene.estafetteDoes(script);
    await scene.startSession();

    await scene.pi.type("estafette");

    assert.ok(scene.warnings()[0]?.startsWith(`program: does not run, at ${scene.home}/.local/bin/estafette; `), JSON.stringify(scene.pi.notices));
  });
}

const HOW_TO_BE_SEEN =
  "estafette finds its server by the system's list of processes and by its runtime directory: let pi read both, which a sandbox may refuse it, and messages are shown without a reload.";

for (const [reason, hide, cause] of [
  ["ps is refused", (scene: Scene) => scene.psDoes("echo 'ps: Operation not permitted' >&2; exit 126"), "ps: Operation not permitted"],
  ["ps ends well without a word", (scene: Scene) => scene.psDoes("exit 0"), "`ps` told nothing"],
  ["ps says a word on standard error alone", (scene: Scene) => scene.psDoes("echo 'ps: no /proc here' >&2"), "ps: no /proc here"],
  ["ps prints what is no list", (scene: Scene) => scene.psDoes("echo 'no list today'"), "`ps` gave no list that can be read"],
  ["ps names no command", (scene: Scene) => scene.psDoes("/bin/ps \"$@\" | sed 's/ [^ ]*node .*/ (node)/'"), "the system does not tell what process \\d+ is"],
  ["the runtime directory cannot be read", (scene: Scene) => writeFile(scene.socketDirectory, ""), "ENOTDIR.*"],
] as const) {
  test(`where ${reason} from the start, the person is told that the server cannot be seen, why, and what helps`, async (t) => {
    const scene = await Scene.of(t, { processTree: undefined });
    await scene.startSession();
    if (cause !== "ENOTDIR.*") await scene.startServer();
    await hide(scene);

    await scene.look();
    await scene.lookFor(LONGER_THAN_A_START_MS);
    await scene.pi.type("estafette");

    assert.equal(scene.warnings().length, 2);
    assert.match(scene.warnings()[0]!, new RegExp(`^No message from other agents can be shown: it cannot be seen whether the estafette server runs \\(${cause}\\)\\. `));
    assert.ok(scene.warnings()[0]!.endsWith(HOW_TO_BE_SEEN));
    assert.match(scene.warnings()[1]!, new RegExp(`^server: it cannot be seen whether it runs \\(${cause}\\)$`, "m"));
    assert.ok(scene.warnings()[1]!.includes(`messages: not shown. ${HOW_TO_BE_SEEN}`));
  });
}

test("a look that fails is no fault beside a standing connection, and is one once the connection closed", async (t) => {
  const scene = await Scene.of(t, { processTree: undefined });
  const server = await scene.connected();
  await scene.psDoes("exit 1");

  await scene.look();
  await scene.pi.type("estafette");

  assert.match(scene.pi.notices[0]!.text, /^messages: shown as they arrive$/m);
  server.closeClients();
  await server.tells("clientLeft");
  await scene.look();
  await scene.pi.type("estafette");
  assert.match(scene.pi.lastReport.text, /^server: it cannot be seen whether it runs /m);
});

test("a ps that gives no answer is given up, and told as such", async (t) => {
  const scene = await Scene.of(t, { processTree: undefined });
  await scene.startSession();
  await scene.startServer();
  await scene.pi.type("estafette");
  assert.match(scene.pi.notices[0]!.text, /^server: it cannot be seen whether it runs \(the first look is not over yet\)$/m);

  const started = await scene.psHangs();
  const looking = scene.look();
  const ps = await started();
  scene.runOutOfPatience();
  await looking;
  await scene.pi.type("estafette");

  assert.match(scene.pi.lastReport.text, /^server: it cannot be seen whether it runs \(the system gave no answer within 5 seconds\)$/m);
  await endOfProcess(EVENT_WITHIN_MS, ps);
});

test("a look that hangs holds up no message that waits for the end of a compaction", async (t) => {
  const scene = await Scene.of(t, { processTree: undefined });
  const server = await scene.connected();
  const compacted = await scene.pi.compact();
  server.deliver("anna", "one");
  await scene.taken(server);
  const started = await scene.psHangs();
  const looking = scene.look();
  await started();
  await compacted();

  await scene.look();
  assert.deepEqual(scene.bodies(), ["one"]);
  await scene.psDoes("exit 2");
  scene.runOutOfPatience();
  await looking;
  await scene.pi.until("the model is asked, behind a look of its first request", () => scene.pi.requests.length === 1);
});

test("a server whose inbox refuses is told with the cause", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();

  await server.stopListening();
  await scene.look();
  await scene.lookFor(LONGER_THAN_A_START_MS);

  assert.equal(scene.warnings().length, 1);
  assert.match(scene.warnings()[0]!, new RegExp(`runs as process ${server.pid}, but its inbox gives no connection \\(connect ECONNREFUSED `));
});

test("a line that cannot be read as a message is told and counted, and what follows it is not lost", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();

  const lastReadable = { seq: 1, id: "last", from: "ben", body: "from the last day", sent_at: LAST_TIME_OF_A_DATE };
  server.writeRaw('{"seq": 1, "from": "anna"}\nnot json\n');
  server.writeRaw(`${JSON.stringify({ ...lastReadable, id: "past", sent_at: LAST_TIME_OF_A_DATE + 1 })}\n`);
  server.writeRaw(`${JSON.stringify({ ...lastReadable, id: "to-no-name", to: 1 })}\n`);
  server.deliver("anna", "one");
  await scene.pi.until("the message after the lines", () => scene.bodies().length > 0);
  await scene.pi.type("estafette");

  assert.deepEqual(scene.bodies(), ["one"]);
  assert.equal(scene.warnings().length, 1);
  assert.equal(
    scene.warnings()[0],
    "estafette left out a message that cannot be read by this version of the extension. `pi update --extensions` updates it, and /estafette counts what is left out.",
  );
  assert.match(scene.pi.lastReport.text, /^left out: 4 that this version cannot read; 0 by the limits /m);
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
    const words = `estafette needs pi 1.2.0 or newer, and this is ${piVersion}: here a message that wakes the session would bring the model a turn without its system prompt. \`pi update\` updates pi; start it again afterwards.`;
    assert.deepEqual(scene.warnings(), [words, words]);
  }
});

test("a session that ends during a look is told nothing any more", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.look();
  scene.pass(LONGER_THAN_A_START_MS);

  const look = scene.look();
  await scene.pi.unload("new");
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
  await scene.pi.prompt("build it");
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
  await scene.pi.prompt("build it");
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
