import assert from "node:assert/strict";
import { chmod, lstat, mkdir, readFile, rename, unlink } from "node:fs/promises";
import { dirname } from "node:path";
import { test } from "node:test";

import { leaveDeadSocket, nextEvent, until, within } from "./bounded.ts";
import { HELP_OF_AN_OLDER_PROGRAM, linesOfTheExtension, Scene, type StandInServer } from "./scene.ts";
import { EVENT_WITHIN_MS } from "./stand-in-pi.ts";
import { noKeeper, OLDER_THAN_THE_EXTENSION } from "./told-of-a-program.ts";

const LONGER_THAN_A_REPEATED_BODY_IS_HELD_MS = 30_001;
/** The process every other one descends from, which no session started. */
const FIRST_PROCESS = 1;
/** Larger than any process id of the systems pi runs on. */
const NO_PROCESS_HAS_THIS_ID = 99_999_999;
const LOOKS_IN_A_MINUTE = 30;
const TRUE_PS = 'exec /bin/ps "$@"';
const LONGER_THAN_A_START_MS = 10_001;
const SERVER_CONNECTS_AFTER_MS = 1_000;

/** The arguments the server is registered with, or nothing where none is. */
function serverArguments({ pi }: Scene): readonly string[] | undefined {
  const server = pi.mcpServers.get("estafette");
  return server !== undefined && "command" in server ? server.args : undefined;
}

/** Starts a session, asks the doctor, and wants the person told both times what is at fault, with no server registered. */
async function wantToldAndNoServer(scene: Scene, fault: string): Promise<void> {
  await scene.startSession();
  await scene.pi.type("estafette");

  const told = { text: fault, level: "warning" };
  assert.deepEqual(scene.pi.notices, [told, told]);
  assert.equal(scene.pi.mcpServers.size, 0);
}

for (const [where, takeAway] of [
  ["nowhere", (keeper: string) => unlink(keeper)],
  [
    "elsewhere in PATH alone",
    async (keeper: string, elsewhere: string) => {
      await mkdir(dirname(elsewhere), { recursive: true });
      await rename(keeper, elsewhere);
    },
  ],
] as const) {
  test(`where the keeper stands ${where} a person is told its name and the place beside the program, and no server is registered`, async (t) => {
    const scene = await Scene.of(t);
    await takeAway(`${scene.home}/.local/bin/estafette-keeper`, `${scene.home}/bin/estafette-keeper`);

    await wantToldAndNoServer(scene, noKeeper(scene));
  });
}

/** The faults beside which the extension registers no server of its own: how each comes about, and what the person is told of it. */
const FAULTS_OF_AN_INSTALLATION = [
  ["an older program", (scene: Scene) => scene.estafetteDoes("exit", HELP_OF_AN_OLDER_PROGRAM), () => OLDER_THAN_THE_EXTENSION],
  ["a missing keeper", (scene: Scene) => unlink(`${scene.home}/.local/bin/estafette-keeper`), noKeeper],
] as const;

for (const [fault, bringAbout, words] of FAULTS_OF_AN_INSTALLATION) {
  test(`beside ${fault} the messages of a server that the person registered by hand are shown, and the extension registers none`, async (t) => {
    const scene = await Scene.of(t);
    await bringAbout(scene);
    await scene.startSession();
    const server = await scene.startServerThePersonRegistered();
    await scene.look();

    server.deliver("anna", "one");
    await scene.pi.until("the message", () => scene.bodies().length > 0);

    assert.deepEqual(scene.bodies(), ["one"]);
    assert.equal(scene.pi.mcpServers.size, 0);
    assert.deepEqual(scene.warnings(), [words(scene)]);
  });
}

for (const [fault, bringAbout, words] of FAULTS_OF_AN_INSTALLATION) {
  test(`beside ${fault} and no server at all the person is told of the fault once at the start and of nothing later`, async (t) => {
    const scene = await Scene.of(t);
    await bringAbout(scene);
    await scene.startSession();

    await scene.look();
    await scene.lookFor(LONGER_THAN_A_START_MS);
    await scene.lookFor(LONGER_THAN_A_START_MS);
    await scene.pi.sectionsOfARun();
    await scene.pi.sectionsOfARun();

    assert.deepEqual(scene.warnings(), [words(scene)]);
  });
}

for (const [fault, bringAbout, words] of FAULTS_OF_AN_INSTALLATION) {
  test(`beside ${fault} the person is told of it once more at every further start of a session`, async (t) => {
    const scene = await Scene.of(t);
    await bringAbout(scene);

    await scene.startSession();
    await scene.pi.fire("session_start", { reason: "new" });
    await scene.reload();

    assert.deepEqual(scene.warnings(), [words(scene), words(scene), words(scene)]);
  });
}

for (const [where, machine, bringAbout] of [
  ["where a server is registered", {}, () => Promise.resolve()],
  ["without the program", { environment: { PATH: "/nonexistent" } }, () => Promise.resolve()],
  ["in a pi below 1.2.0", { piVersion: "1.1.9" }, () => Promise.resolve()],
  ...FAULTS_OF_AN_INSTALLATION.map(([fault, bring]) => [`beside ${fault}`, {}, bring] as const),
] as const) {
  test(`${where} pi shows a person what /estafette is for`, async (t) => {
    const scene = await Scene.of(t, machine);
    await bringAbout(scene);

    await scene.startSession();

    assert.equal(scene.pi.descriptionOf("estafette"), "Show whether messages from other agents reach this session, and what to do where they do not");
  });
}

test("the program is given 5 seconds for its help and for its version, and the keeper 30 for its doctor", async (t) => {
  const scene = await Scene.of(t);

  await scene.startSession();
  await scene.pi.type("estafette");

  assert.deepEqual(scene.patiencesInMs, [5_000, 5_000, 30_000]);
});

test("a program that fails at its help and whose server then does not run is told of as a server that does not run", async (t) => {
  const scene = await Scene.of(t);
  await scene.estafetteDoes("exit", "exit 2");
  await scene.startSession();

  await scene.look();
  await scene.lookFor(LONGER_THAN_A_START_MS);

  const [told = "", ...more] = scene.warnings();
  assert.ok(told.startsWith("No message from other agents can be shown: the estafette server does not run. "), told);
  assert.deepEqual(more, []);
});

test("beside a fault a server of the person's that was followed and is gone is told of too", async (t) => {
  const scene = await Scene.of(t);
  await scene.estafetteDoes("exit", HELP_OF_AN_OLDER_PROGRAM);
  await scene.startSession();
  const server = await scene.startServerThePersonRegistered();
  await scene.look();

  await server.end();
  await scene.look();
  await scene.lookFor(LONGER_THAN_A_START_MS);

  const [, gone, ...more] = scene.warnings();
  assert.match(gone ?? "", /^No message from other agents can be shown: the estafette server does not run\. /);
  assert.deepEqual(more, []);
});

/** Has the next run's first prompt come before pi has a server's tools, which it has a little later, and wants the model told what that server says. */
async function wantTheFirstPromptToWaitForTheServer(scene: Scene): Promise<void> {
  scene.pi.serverInstructions = undefined;
  scene.onPause = () => {
    if (scene.time >= SERVER_CONNECTS_AFTER_MS) scene.pi.serverInstructions = "Words of the server.";
  };

  const { estafette } = await scene.pi.sectionsOfARun();

  assert.match(estafette ?? "", /^Words of the server\./);
}

test("the first prompt waits for the extension's own server though a look found none yet", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.look();

  await wantTheFirstPromptToWaitForTheServer(scene);
});

test("beside a fault /estafette shows the fault, and then how the messages of the person's server fare", async (t) => {
  const scene = await Scene.of(t);
  await unlink(`${scene.home}/.local/bin/estafette-keeper`);
  await scene.startSession();
  const server = await scene.startServerThePersonRegistered();
  await scene.look();

  await scene.pi.type("estafette");

  assert.deepEqual(scene.pi.notices.at(-1), {
    level: "warning",
    text: [noKeeper(scene), ...linesOfTheExtension(scene, server)].join("\n"),
  });
});

for (const [beside, takeAway] of [
  ["a keeper", () => Promise.resolve()],
  ["no keeper", (keeper: string) => unlink(keeper)],
] as const) {
  test(`a program beside ${beside} whose help of \`mcp\` names none is told of as older, and no server is registered`, async (t) => {
    const scene = await Scene.of(t);
    await scene.estafetteDoes("exit", HELP_OF_AN_OLDER_PROGRAM);
    await takeAway(`${scene.home}/.local/bin/estafette-keeper`);

    await wantToldAndNoServer(scene, OLDER_THAN_THE_EXTENSION);
  });
}

/** Wants the server registered beside the keeper, as that of a program of today, and nothing told. */
function wantServerWithTheKeeper(scene: Scene): void {
  assert.deepEqual(serverArguments(scene), ["mcp", "--keeper", `${scene.home}/.local/bin/estafette-keeper`]);
  assert.deepEqual(scene.pi.notices, []);
}

for (const [how, onHelp] of [
  ["fails at its help", `${HELP_OF_AN_OLDER_PROGRAM}; exit 2`],
  ["prints no help", "exit 0"],
  ["prints its help on standard error alone", `${HELP_OF_AN_OLDER_PROGRAM} >&2`],
] as const) {
  test(`a program that ${how} is not taken for older: its server is started with the keeper, and nothing is told`, async (t) => {
    const scene = await Scene.of(t);
    await scene.estafetteDoes("exit", onHelp);

    await scene.startSession();

    wantServerWithTheKeeper(scene);
  });
}

test("a program that does not end its help is not taken for older: its server is started with the keeper, and nothing is told", async (t) => {
  const scene = await Scene.of(t);
  const asked = await scene.leavesAChild("the help of estafette", "wait");

  const started = scene.startSession();
  await asked();
  scene.runOutOfPatience();
  await within(EVENT_WITHIN_MS, "the session starts", () => started);

  wantServerWithTheKeeper(scene);
});

test("the server is registered with every tool declared and the keeper beside the program, from ~/.local/bin before PATH", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();

  assert.deepEqual([...scene.pi.mcpServers], [
    ["estafette", { command: `${scene.home}/.local/bin/estafette`, args: ["mcp", "--keeper", `${scene.home}/.local/bin/estafette-keeper`], exposure: "direct" }],
  ]);
});

test("a program that stands in PATH alone is found there", async (t) => {
  const elsewhere = await Scene.of(t, { installedIn: "elsewhere" });
  const environment = { ...elsewhere.machine.environment, PATH: `:/nonexistent:${elsewhere.home}/elsewhere:${process.env["PATH"]}` };
  const scene = await Scene.of(t, { installedIn: "unused", environment });
  await scene.startSession();

  const server = scene.pi.mcpServers.get("estafette");
  assert.ok(server !== undefined && "command" in server);
  assert.equal(server.command, `${elsewhere.home}/elsewhere/estafette`);
  assert.deepEqual(server.args, ["mcp", "--keeper", `${elsewhere.home}/elsewhere/estafette-keeper`]);
});

test("a look asks ps for this session's own server alone, one process at a time, beside a stranger, another session's server and a dead one's socket", async (t) => {
  const scene = await Scene.of(t, { processTree: undefined });
  const server = await scene.connected();
  await scene.startServerOfAnotherSession();
  for (const pid of [FIRST_PROCESS, NO_PROCESS_HAS_THIS_ID]) await leaveDeadSocket(EVENT_WITHIN_MS, `${scene.socketDirectory}/${pid}.sock`);
  await scene.look();
  const asked = `${scene.home}/asked-of-ps`;
  await scene.psDoes(`echo "$*" >> "${asked}"; ${TRUE_PS}`);

  await scene.look();

  assert.equal(await readFile(asked, "utf8"), `-o pid=,ppid=,args= -p ${server.pid}\n`);
});

test("a server that takes the process id, and so the socket's name, of a stranger is followed by its own socket", async (t) => {
  const scene = await Scene.of(t, { showsProcessesAsFiles: true });
  await scene.startSession();
  const server = await scene.startServer();
  await scene.showsProcess(server.pid, { parent: FIRST_PROCESS });
  await scene.look();
  const { client } = await scene.strangerListensInPlaceOf(server);
  await scene.showsProcess(server.pid, { parent: scene.machine.pid });

  await scene.look();

  await client;
});

test("a server that had another parent for one look, as beneath a debugger, is followed again within a minute", async (t) => {
  const scene = await Scene.of(t, { showsProcessesAsFiles: true });
  const server = await scene.connected();
  await scene.showsProcess(server.pid, { parent: FIRST_PROCESS });
  await scene.look();
  await server.tells("clientLeft");
  await scene.showsProcess(server.pid, { parent: scene.machine.pid });

  await scene.lookTimes(LOOKS_IN_A_MINUTE);

  await server.tells("clientSince");
});

test("a socket whose file changed in place, as one that was given a dead one's inode, is asked about anew", async (t) => {
  const scene = await Scene.of(t, { showsProcessesAsFiles: true });
  await scene.startSession();
  const server = await scene.startServer();
  await scene.showsProcess(server.pid, { parent: FIRST_PROCESS });
  await scene.look();
  await scene.showsProcess(server.pid, { parent: scene.machine.pid });
  const socket = `${scene.socketDirectory}/${server.pid}.sock`;
  const before = await lstat(socket, { bigint: true });
  const after = await until(EVENT_WITHIN_MS, "the file system moves the time of change", async () => {
    await chmod(socket, Number(before.mode));
    const now = await lstat(socket, { bigint: true });
    return now.ctimeNs === before.ctimeNs ? undefined : now;
  });

  await scene.look();

  assert.equal(after.ino, before.ino);
  await server.tells("clientSince");
});

test("the server of another session is not followed", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.startServerOfAnotherSession();
  await scene.look();

  await scene.pi.type("estafette");

  assert.match(scene.pi.notices[0]!.text, /^server: does not run$/m);
});

test("a server is this session's by the process id and the user id that the machine gives", async (t) => {
  const scene = await Scene.of(t, { pid: process.pid + 1, uid: process.getuid!() + 1, showsProcessesAsFiles: true });
  const server = await scene.connected();

  await scene.pi.type("estafette");

  assert.match(scene.pi.notices[0]!.text, new RegExp(`^server: runs as process ${server.pid}$`, "m"));
});

test("the model is told the server's instructions and how pi shows a message, once the server is there", async (t) => {
  const scene = await Scene.of(t);
  await scene.connected();
  scene.pi.serverInstructions = "Words of the server.";

  const { estafette } = await scene.pi.sectionsOfARun();

  assert.match(estafette ?? "", /^Words of the server\.\n\nIn this session .* from another agent, never from the person/);
});

test("the first prompt waits while the server connects", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();

  await wantTheFirstPromptToWaitForTheServer(scene);

  assert.equal(scene.time, SERVER_CONNECTS_AFTER_MS);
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

test("a new server, whose numbers begin again, loses and doubles nothing", async (t) => {
  const scene = await Scene.of(t);
  const first = await scene.connected();
  await scene.pi.prompt("build it");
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

test("a new server that starts before the old one ended is followed from its own first message", async (t) => {
  const scene = await Scene.of(t);
  const first = await scene.connected();
  await scene.pi.prompt("build it");
  first.deliver("anna", "one");
  assert.equal(await scene.taken(first), 1);

  const second = await scene.startServer();
  second.deliver("anna", "two");
  await scene.look();

  assert.equal(await second.tells("clientSince"), 0);
});

/** Has a server deliver a message and gives the last line of what the model reads of it. */
async function lastLineTheModelReads(scene: Scene, server: StandInServer): Promise<string | undefined> {
  server.deliver("anna", "one");
  await scene.pi.until("a request to the model", () => scene.pi.requests.length === 1);
  return scene.pi.requests[0]![0]!.split("\n").at(-1);
}

test("where this pi runs a second server, as under another name a person gave, a message names no tool that may be the wrong one", async (t) => {
  const scene = await Scene.of(t);
  await scene.connected();
  const second = await scene.startServer();
  await scene.look();

  assert.equal(await lastLineTheModelReads(scene, second), "Reply with the send tool.");
});

test("where pi declares no send tool of the extension's name to the model, as with a person's own server in its place, a message names none", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.activeTools = ["read", "mcp__mail__send"];

  assert.equal(await lastLineTheModelReads(scene, server), "Reply with the send tool.");
});

test("where pi has the send tool of another server, as of a person's own under another name, a message names none", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.toolsOfOthers = ["mcp__mail__send"];

  assert.equal(await lastLineTheModelReads(scene, server), "Reply with the send tool.");
});

test("where another extension has a tool that ends alike and is no MCP server's, a message still names the send tool", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  scene.pi.toolsOfOthers = ["notes__send"];

  assert.equal(await lastLineTheModelReads(scene, server), "Reply with the `mcp__estafette__send` tool.");
});

test("a message is drawn in a form of its own that names its sender and holds no control character", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  server.deliver("anna", "red \u001b[31mtext\u001b]0;title\u0007\r\nsecond\tline");
  await scene.pi.until("the message", () => scene.pi.shown.length === 1);

  const drawn = scene.pi.draw(scene.pi.shown[0]!);

  assert.match(drawn, /anna, another agent, 2026-12-27 12:03 UTC/);
  assert.match(drawn, /red \[31mtext/);
  assert.match(drawn, /second   line/);
  assert.doesNotMatch(drawn, /[\u0000-\u0009\u000b-\u001f]/);
  assert.doesNotMatch(drawn, /Reply with/);
});

test("a session that ends lets go at once of a server that the person registered in the place of the extension's, and looks for none", async (t) => {
  const scene = await Scene.of(t);
  scene.pi.runsServerOfThePerson = true;
  await scene.startSession();
  const server = await scene.startServerThePersonRegistered();
  await scene.look();

  await scene.pi.unload("new");
  await server.tells("clientLeft");

  assert.equal(scene.isLooking, false);
});

test("a connection ends with its own server, whoever else listens on the socket of that name", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  const own = await scene.startServer();
  const stranger = await scene.strangerListensInPlaceOf(own);
  await scene.look();
  const closed = nextEvent(EVENT_WITHIN_MS, "the extension lets go of the stranger's socket", await stranger.client, "close");

  await own.end();
  await scene.look();
  await closed;

  assert.deepEqual(scene.bodies(), []);
});

/** Has a look of the extension fail with one message shown, and wants the next message shown behind it and neither twice. */
async function wantNothingShownTwice(scene: Scene, server: StandInServer, blind: () => Promise<void>, heal: () => Promise<void>): Promise<void> {
  server.deliver("anna", "one");
  await scene.pi.until("a request to the model", () => scene.pi.requests.length === 1);
  await scene.pi.finishAnswer();
  scene.pass(LONGER_THAN_A_REPEATED_BODY_IS_HELD_MS);

  await blind();
  await scene.look();
  await heal();
  await scene.look();
  server.deliver("anna", "two");
  assert.equal(await scene.taken(server), 2);

  await scene.pi.finishAnswer();
  assert.deepEqual(scene.bodies(), ["one", "two"]);
}

for (const [failure, script] of [
  ["cannot start", "exec /nonexistent/ps"],
  ["fails without a word", "exit 1"],
  ["is killed", "kill -KILL $$"],
  ["ends well and prints nothing", "exit 0"],
  ["prints what is no list", "echo 'ps: no list today'"],
  ["prints a part of the list and fails", '/bin/ps -o pid=,ppid=,args= -p $PPID; exit 1'],
  ["prints the server's line without its parent", "/bin/ps \"$@\" | sed 's/^ *\\([0-9]*\\) .* node .*/\\1/'"],
  ["names the server without its command", "/bin/ps \"$@\" | sed 's/ [^ ]*node .*/ (node)/'"],
]) {
  test(`a server is followed on from its last message when ps ${failure}`, async (t) => {
    const scene = await Scene.of(t, { processTree: undefined });
    const server = await scene.connected();

    await wantNothingShownTwice(scene, server, () => scene.psDoes(script!), () => scene.psDoes(TRUE_PS));
  });
}

test("a server is followed on from its last message when its files among the processes cannot be read, and let go once they are gone", async (t) => {
  const scene = await Scene.of(t, { showsProcessesAsFiles: true });
  const server = await scene.connected();
  const shown = scene.shownAt(server.pid);

  await wantNothingShownTwice(
    scene,
    server,
    async () => {
      await rename(`${shown}/stat`, `${shown}/true-stat`);
      await mkdir(`${shown}/stat`);
    },
    async () => {
      await rename(`${shown}/stat`, `${shown}/unreadable-stat`);
      await rename(`${shown}/true-stat`, `${shown}/stat`);
    },
  );

  await rename(shown, `${shown}-ended`);
  await scene.look();
  await server.tells("clientLeft");
});

test("a server is followed on from its last message when the directory of its socket cannot be read", async (t) => {
  const scene = await Scene.of(t);
  const server = await scene.connected();
  const directory = scene.socketDirectory;

  await wantNothingShownTwice(
    scene,
    server,
    () => rename(directory, `${directory}-away`),
    () => rename(`${directory}-away`, directory),
  );
});
