import assert from "node:assert/strict";
import { rename, unlink, writeFile } from "node:fs/promises";
import { test, type TestContext } from "node:test";

import { BEFORE_THE_DIGITS } from "./key-text.ts";
import { DOES_AS_THE_STAND_IN, HELP_OF_AN_OLDER_PROGRAM, type JoinAnswer, Scene } from "./scene.ts";
import { StandInPi } from "./stand-in-pi.ts";
import { TOLD_OF_ANOTHER_KEY, toldOfAConversationWithoutAHandedKey } from "./told-of-a-key.ts";

const JOIN = "mcp__estafette__join";
const BEN_KNOWN_AS_BEN_2 =
  '{"joined":"ben-2","note":"another ben is here, so the others know you as ben-2; join again as ben; this network names no host"}';

/** The parameters the session's server is started with, less the keeper, which every start names. */
function serverParameters({ pi, home }: Scene): readonly string[] {
  const server = pi.mcpServers.get("estafette");
  assert.ok(server !== undefined && "command" in server);
  const [subcommand = "", option, keeper, ...member] = server.args ?? [];
  assert.deepEqual([option, keeper], ["--keeper", `${home}/.local/bin/estafette-keeper`]);
  return [subcommand, ...member];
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
  ["was refused", '{"code":"name_unknown","message":"No member named ben is kept. If you were given ben and it is new, call `join` again with `new: true`."}', true],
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
  assert.deepEqual(await server.tells("handed"), { keeper: `${scene.home}/.local/bin/estafette-keeper`, name: "ben", card });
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

test("a name that an older version of the extension kept with a card comes back with that card", async (t) => {
  const scene = await Scene.of(t);
  scene.pi.api.appendEntry("estafette-name", { name: "ben", card: "/cards/ben.card.md", session: scene.pi.id });

  await scene.startSession();

  assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben", "--card", "/cards/ben.card.md"]);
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

const BENS_KEY = `${BEFORE_THE_DIGITS}0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0`;
const ANNAS_KEY = `${BEFORE_THE_DIGITS}6e7a1cdd29b0b78fd13af4c5598feff4ef2a97166e3ca6f2e4fbfccd80505bf1`;

/** Whether the model reads a sentence in a run. */
async function isTold(scene: Scene, sentence: string): Promise<boolean> {
  return (await scene.pi.sectionsOfARun())["estafette"]!.includes(sentence);
}

/** Whether the model reads in a run that the conversation was ben's by another key, in either form. */
async function isToldOfAnotherKey(scene: Scene): Promise<boolean> {
  return (await scene.pi.sectionsOfARun())["estafette"]!.includes("This conversation was `ben`, by ");
}

/** Where ben's card stands. */
function bensCard({ home }: Scene): string {
  return `${home}/ben.card.md`;
}

/** What the model reads of ben's card file's conversation while his card stands. */
function toldOfBensCardFile(scene: Scene): string {
  return toldOfAConversationWithoutAHandedKey("ben", bensCard(scene));
}

/** Ends the pi of the session and goes on with the session in one started with this key, or with none. */
async function takeUpWith(scene: Scene, key: string | undefined): Promise<void> {
  await scene.pi.unload("quit");
  scene.handsKey(key);
  await scene.startSession("resume");
}

/** A session in a pi started with this key, or with none, that joined as ben with his card. */
async function bensSession(test: TestContext, key: string | undefined): Promise<Scene> {
  const scene = await Scene.of(test);
  scene.handsKey(key);
  await scene.startSession();
  await scene.pi.answerCall(JOIN, { name: "ben", card: await cardIn(scene, "ben") }, '{"joined":"ben"}');
  return scene;
}

/** The parameters of a server started as ben with his card. */
function benWithHisCard(scene: Scene): string[] {
  return ["mcp", "--name", "ben", "--card", bensCard(scene)];
}

for (const [what, joinedBy, takenUpBy, told] of [
  ["by his card file, with a key at hand", undefined, ANNAS_KEY, toldOfBensCardFile],
  ["by a handed key, without it", BENS_KEY, undefined, () => TOLD_OF_ANOTHER_KEY],
  ["by a handed key, with anna's", BENS_KEY, ANNAS_KEY, () => TOLD_OF_ANOTHER_KEY],
] as const) {
  test(`ben's conversation joined ${what}, joins as nobody for as long as it stays so, and is ben's again as before`, async (t) => {
    const scene = await bensSession(t, joinedBy);
    assert.ok(!(await isToldOfAnotherKey(scene)));

    await takeUpWith(scene, takenUpBy);

    assert.deepEqual(serverParameters(scene), ["mcp"]);
    assert.ok(await isTold(scene, told(scene)));
    assert.ok(await isTold(scene, told(scene)));
    await takeUpWith(scene, joinedBy);
    assert.deepEqual(serverParameters(scene), benWithHisCard(scene));
    assert.ok(!(await isToldOfAnotherKey(scene)));
  });
}

for (const [what, joinedBy, takenUpBy] of [
  ["a key that is set and empty is none", undefined, ""],
  ["a key that was set and empty is none", "", undefined],
  ["a key of blanks alone is none", undefined, " \n"],
  ["a line end after a key makes no other key", BENS_KEY, `${BENS_KEY}\n`],
  ["a line end that a key had makes no other key", `${BENS_KEY}\n`, BENS_KEY],
] as const) {
  test(what, async (t) => {
    const scene = await bensSession(t, joinedBy);

    await takeUpWith(scene, takenUpBy);

    assert.deepEqual(serverParameters(scene), benWithHisCard(scene));
  });
}

for (const [reason, successor] of [
  ["new", () => new StandInPi()],
  ["fork", (replaced: StandInPi) => new StandInPi({ copiedFrom: replaced })],
] as const) {
  test(`/${reason} hands the key that the conversation joined by on with the name`, async (t) => {
    const scene = await bensSession(t, BENS_KEY);
    await takeUpWith(scene, ANNAS_KEY);

    await scene.replaceSession(reason, successor(scene.pi));

    assert.deepEqual(serverParameters(scene), ["mcp"]);
    assert.ok(await isToldOfAnotherKey(scene));
    await takeUpWith(scene, BENS_KEY);
    assert.deepEqual(serverParameters(scene), benWithHisCard(scene));
  });
}

test("an answered join keeps the name by the key at hand, without the card of another key", async (t) => {
  const scene = await bensSession(t, BENS_KEY);
  await takeUpWith(scene, ANNAS_KEY);

  await scene.pi.answerCall(JOIN, { name: "ben" }, '{"joined":"ben"}');

  assert.ok(!(await isToldOfAnotherKey(scene)));
  await scene.reload();
  assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben"]);
  await takeUpWith(scene, BENS_KEY);
  assert.deepEqual(serverParameters(scene), ["mcp"]);
});

test("a join by the card that the second form names brings name and card back with that key", async (t) => {
  const scene = await bensSession(t, undefined);
  await takeUpWith(scene, ANNAS_KEY);
  assert.ok(await isTold(scene, toldOfBensCardFile(scene)));

  await scene.pi.answerCall(JOIN, { name: "ben", card: bensCard(scene) }, '{"joined":"ben"}');

  assert.ok(!(await isToldOfAnotherKey(scene)));
  await takeUpWith(scene, ANNAS_KEY);
  assert.deepEqual(serverParameters(scene), benWithHisCard(scene));
});

test("a session kept from its server by an older program is ben's again over two /new, once a newer one is installed and it is reloaded", async (t) => {
  const scene = await bensSession(t, BENS_KEY);
  await scene.estafetteDoes(DOES_AS_THE_STAND_IN, HELP_OF_AN_OLDER_PROGRAM);
  await scene.reload();
  await scene.replaceSession("new");
  await scene.replaceSession("new");
  assert.equal(scene.pi.mcpServers.size, 0);

  await scene.estafetteDoes(DOES_AS_THE_STAND_IN);
  await scene.reload();

  assert.deepEqual(serverParameters(scene), benWithHisCard(scene));
});

test("a card kept for a conversation is not named to the model once its file is gone", async (t) => {
  const scene = await bensSession(t, undefined);
  await unlink(bensCard(scene));

  await takeUpWith(scene, ANNAS_KEY);

  assert.ok(await isTold(scene, toldOfAConversationWithoutAHandedKey("ben")));
});

test("a name that an older version of the extension kept is not given to a handed key", async (t) => {
  const scene = await Scene.of(t);
  scene.pi.api.appendEntry("estafette-name", { name: "ben", session: scene.pi.id });
  scene.handsKey(ANNAS_KEY);

  await scene.startSession();

  assert.deepEqual(serverParameters(scene), ["mcp"]);
  assert.ok(await isTold(scene, toldOfAConversationWithoutAHandedKey("ben")));
});

test("a member that an older version of the extension left as it was updated in a running pi goes on over /new", async (t) => {
  const scene = await Scene.of(t);
  const successor = new StandInPi();
  scene.machine.leftBySessions.set(successor.file, { name: "ben", keyMark: undefined });

  await scene.startSessionIn(successor);

  assert.deepEqual(serverParameters(scene), ["mcp", "--name", "ben"]);
});
