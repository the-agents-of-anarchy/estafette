import assert from "node:assert/strict";
import { rename, writeFile } from "node:fs/promises";
import { test } from "node:test";

import { type JoinAnswer, Scene } from "./scene.ts";
import { StandInPi } from "./stand-in-pi.ts";

const JOIN = "mcp__estafette__join";
const BEN_KNOWN_AS_BEN_2 =
  '{"joined":"ben-2","note":"another ben is here, so the others know you as ben-2; join again as ben; this network names no host"}';

/** The parameters the session's server is started with. */
function serverParameters({ pi }: Scene): readonly string[] {
  const server = pi.mcpServers.get("estafette");
  assert.ok(server !== undefined && "command" in server);
  return server.args ?? [];
}

/** Has the agent call `join` of a server started as the extension has pi start it, and gives the answer. */
async function join(scene: Scene, input: object): Promise<JoinAnswer> {
  const server = await scene.startServer();
  const { answer, isError } = await server.join(input);
  await scene.pi.answerCall(JOIN, input, answer, { isError });
  return { answer, isError };
}

/** Writes a card into the person's home, and gives its path. */
async function cardIn({ home }: Scene, name: string): Promise<string> {
  const path = `${home}/${name}.card.md`;
  await writeFile(path, `# ${name}\n`);
  return path;
}

for (const [what, ben, benAtTheStart] of [
  ["name", { name: "ben" }, ["mcp", "--name", "ben"]],
  ["name with its card", { name: "ben", card: "/cards/ben.card.md" }, ["mcp", "--name", "ben", "--card", "/cards/ben.card.md"]],
] as const) {
  test(`a session that joined is reloaded under its ${what}`, async (t) => {
    const scene = await Scene.of(t);
    await scene.startSession();
    assert.deepEqual(serverParameters(scene), ["mcp"]);
    await scene.pi.answerCall(JOIN, ben, '{"joined":"ben"}');

    await scene.reload();

    assert.deepEqual(serverParameters(scene), benAtTheStart);
  });

  test(`a session that pi ended and goes on with has its ${what} again`, async (t) => {
    const scene = await Scene.of(t);
    await scene.startSession();
    await scene.pi.answerCall(JOIN, ben, '{"joined":"ben"}');

    await scene.pi.unload("quit");
    await scene.startSession();

    assert.deepEqual(serverParameters(scene), benAtTheStart);
  });

  test(`a session forked from another beside it takes no ${what}, and keeps its own once it has joined`, async (t) => {
    const scene = await Scene.of(t);
    await scene.startSession();
    await scene.pi.answerCall(JOIN, ben, '{"joined":"ben"}');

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
    test(`the ${what} goes on with the window over /${reason}, again and again, and stays with the session left`, async (t) => {
      const scene = await Scene.of(t);
      const first = scene.pi;
      await scene.startSession();
      await scene.pi.answerCall(JOIN, ben, '{"joined":"ben"}');

      await scene.replaceSession(reason, successor(scene.pi));
      assert.deepEqual(serverParameters(scene), benAtTheStart);
      await scene.replaceSession(reason, successor(scene.pi));
      assert.deepEqual(serverParameters(scene), benAtTheStart);
      await scene.reload();
      assert.deepEqual(serverParameters(scene), benAtTheStart);

      await scene.replaceSession("resume", first);
      assert.deepEqual(serverParameters(scene), benAtTheStart);
    });
  }

  test(`the ${what} goes on over /new in a pi that keeps no session file, and to that one session alone`, async (t) => {
    const scene = await Scene.of(t);
    await scene.startSessionIn(new StandInPi({ isInMemory: true }));
    await scene.pi.answerCall(JOIN, ben, '{"joined":"ben"}');

    await scene.replaceSession("new", new StandInPi({ isInMemory: true }));
    assert.deepEqual(serverParameters(scene), benAtTheStart);

    await scene.startSessionIn(new StandInPi({ isInMemory: true }));
    assert.deepEqual(serverParameters(scene), ["mcp"]);
  });

  test(`the ${what} goes on over /fork in a pi that keeps no session file, and to that one session alone`, async (t) => {
    const scene = await Scene.of(t);
    await scene.startSessionIn(new StandInPi({ isInMemory: true }));
    await scene.pi.answerCall(JOIN, ben, '{"joined":"ben"}');

    await scene.replaceSession("fork", new StandInPi({ isInMemory: true, copiedFrom: scene.pi }));
    assert.deepEqual(serverParameters(scene), benAtTheStart);

    await scene.startSessionIn(new StandInPi({ isInMemory: true, copiedFrom: scene.pi }));
    assert.deepEqual(serverParameters(scene), ["mcp"]);
  });

  test(`a session that is resumed has its own ${what} or none, whatever the one it replaces had`, async (t) => {
    const scene = await Scene.of(t);
    const sessionOfBen = scene.pi;
    await scene.startSession();
    await scene.pi.answerCall(JOIN, ben, '{"joined":"ben"}');

    await scene.replaceSession("resume", new StandInPi());
    assert.deepEqual(serverParameters(scene), ["mcp"]);
    await scene.pi.answerCall(JOIN, { name: "anna" }, '{"joined":"anna"}');
    await scene.replaceSession("resume", sessionOfBen);
    assert.deepEqual(serverParameters(scene), benAtTheStart);
  });

  test(`a session that went back in the tree before its join keeps its ${what}`, async (t) => {
    const scene = await Scene.of(t);
    await scene.startSession();
    await scene.pi.prompt("build it");
    await scene.pi.answerCall(JOIN, ben, '{"joined":"ben"}');
    await scene.pi.finishAnswer();
    const arrive = await scene.pi.moveInTree();
    await arrive("moved");

    await scene.reload();

    assert.deepEqual(serverParameters(scene), benAtTheStart);
  });
}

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

test("a session that then joins by the name the others know it by keeps the one it asked for first, and its card", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.pi.answerCall(JOIN, { name: "ben", card: "/cards/ben.card.md" }, BEN_KNOWN_AS_BEN_2);
  await scene.pi.answerCall(JOIN, { name: "ben-2" }, BEN_KNOWN_AS_BEN_2);

  await scene.reload();

  assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben", "--card", "/cards/ben.card.md"]);
});

test("a session known by another name that joins again by its own, without a card, keeps the card it named first", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.pi.answerCall(JOIN, { name: "ben", card: "/cards/ben.card.md" }, BEN_KNOWN_AS_BEN_2);
  await scene.pi.answerCall(JOIN, { name: "ben" }, BEN_KNOWN_AS_BEN_2);

  await scene.reload();

  assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben", "--card", "/cards/ben.card.md"]);
});

test("a session that was ben, then anna, and is ben again without a card has the name and not the card of the first time", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.pi.answerCall(JOIN, { name: "ben", card: "/cards/ben.card.md" }, '{"joined":"ben"}');
  await scene.reload();
  await scene.pi.answerCall(JOIN, { name: "anna" }, '{"joined":"anna"}');
  await scene.reload();
  await scene.pi.answerCall(JOIN, { name: "ben" }, '{"joined":"ben"}');

  await scene.reload();

  assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben"]);
});

test("a session whose own card is named ben-2 keeps that name", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.pi.answerCall(JOIN, { name: "ben-2" }, '{"joined":"ben-2"}');

  await scene.reload();

  assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben-2"]);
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

for (const [naming, call] of [
  ["no card", { name: "ben" }],
  ["a card that is null", { name: "ben", card: null }],
] as const) {
  test(`a later join that names ${naming} leaves the card that is kept`, async (t) => {
    const scene = await Scene.of(t);
    const card = await cardIn(scene, "ben");
    await scene.startSession();
    await join(scene, { name: "ben", card });
    await scene.reload();
    await join(scene, call);

    await scene.reload();

    assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben", "--card", card]);
  });
}

for (const [when, comeTo] of [
  ["in the same start", async () => {}],
  ["after /reload", (scene: Scene) => scene.reload()],
  [
    "after pi ended and goes on with the session",
    async (scene: Scene) => {
      await scene.pi.unload("quit");
      await scene.startSession();
    },
  ],
  [
    "after /resume brought the session back",
    async (scene: Scene) => {
      const left = scene.pi;
      await scene.replaceSession("resume", new StandInPi());
      await scene.replaceSession("resume", left);
    },
  ],
  ["after /new", (scene: Scene) => scene.replaceSession("new")],
  ["after /fork", (scene: Scene) => scene.replaceSession("fork", new StandInPi({ copiedFrom: scene.pi }))],
] as const) {
  test(`a join under another name ${when}, without a card, keeps that name and not the card of the one before`, async (t) => {
    const scene = await Scene.of(t);
    await scene.startSession();
    await scene.pi.answerCall(JOIN, { name: "ben", card: "/cards/ben.card.md" }, '{"joined":"ben"}');
    await comeTo(scene);
    await scene.pi.answerCall(JOIN, { name: "anna" }, '{"joined":"anna"}');

    await scene.reload();

    assert.deepEqual(serverParameters(scene), ["mcp", "--name", "anna"]);
  });
}

test("a later join that names another card puts it in the place of the one that is kept", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await join(scene, { name: "ben", card: await cardIn(scene, "ben") });
  const another = await cardIn(scene, "ben-at-work");
  await join(scene, { name: "ben", card: another });

  await scene.reload();

  assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben", "--card", another]);
});

test("a join whose card the server refuses leaves the card that is kept", async (t) => {
  const scene = await Scene.of(t);
  const card = await cardIn(scene, "ben");
  await scene.startSession();
  await join(scene, { name: "ben", card });
  const { answer } = await join(scene, { name: "ben", card: "ben-at-work.card.md" });
  assert.match(answer, /"card_refused".* is given by its whole path /);

  await scene.reload();

  assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben", "--card", card]);
});

test("a kept card that is gone is left to the server: the extension says nothing of it and hands it over at each start", async (t) => {
  const scene = await Scene.of(t);
  const card = await cardIn(scene, "ben");
  await scene.startSession();
  await join(scene, { name: "ben", card });
  await rename(card, `${card}.gone`);

  for (const _ of ["once", "again"]) {
    await scene.reload();
    const { isError, answer } = await join(scene, { name: "ben" });
    assert.ok(isError);
    assert.match(answer, /"card_refused".* cannot be read: /);
    assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben", "--card", card]);
  }
  assert.deepEqual(scene.pi.notices, []);
});

test("a name that an older version of the extension kept without a card is taken as it is, and a card joins it later", async (t) => {
  const scene = await Scene.of(t);
  scene.pi.api.appendEntry("estafette-name", { name: "ben", session: scene.pi.id });
  await scene.startSession();
  assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben"]);

  const card = await cardIn(scene, "ben");
  await join(scene, { name: "ben", card });
  await scene.reload();

  assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben", "--card", card]);
});
