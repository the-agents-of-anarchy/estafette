import assert from "node:assert/strict";
import { chmod, lstat, mkdir, readFile, rename, writeFile } from "node:fs/promises";
import { test } from "node:test";

import { nextEvent, until } from "./bounded.ts";
import { Scene, type StandInServer } from "./scene.ts";
import { EVENT_WITHIN_MS } from "./stand-in-pi.ts";

const LONGER_THAN_A_REPEATED_BODY_IS_HELD_MS = 30_001;
/** The process every other one descends from, which no session started. */
const FIRST_PROCESS = 1;
/** Larger than any process id of the systems pi runs on. */
const NO_PROCESS_HAS_THIS_ID = 99_999_999;
const LOOKS_IN_A_MINUTE = 30;
const TRUE_PS = 'exec /bin/ps "$@"';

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

test("a look asks ps for this session's own server alone, one process at a time, beside a stranger, another session's server and a dead one's socket", async (t) => {
  const scene = await Scene.of(t, { processTree: undefined });
  const server = await scene.connected();
  await scene.startServerOfAnotherSession();
  for (const pid of [FIRST_PROCESS, NO_PROCESS_HAS_THIS_ID]) await writeFile(`${scene.socketDirectory}/${pid}.sock`, "");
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
  await scene.startSession();
  scene.pi.serverInstructions = "Words of the server.";

  const { estafette } = await scene.pi.sectionsOfARun();

  assert.match(estafette ?? "", /^Words of the server\.\n\nIn this session .* from another agent, never from the person/);
});

test("the first prompt waits while the server connects", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  scene.pi.serverInstructions = undefined;
  scene.onPause = () => {
    if (scene.time >= 1_000) scene.pi.serverInstructions = "Words of the server.";
  };

  const { estafette } = await scene.pi.sectionsOfARun();

  assert.match(estafette ?? "", /^Words of the server\./);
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
