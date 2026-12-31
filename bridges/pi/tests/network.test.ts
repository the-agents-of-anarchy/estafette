import assert from "node:assert/strict";
import { readFile, unlink, writeFile } from "node:fs/promises";
import { test, type TestContext } from "node:test";

import { askWhose } from "../inbox.ts";
import type { Machine } from "../machine.ts";
import { run, within } from "./bounded.ts";
import { BEFORE_THE_DIGITS } from "./key-text.ts";
import { Scene, type StandInServer } from "./scene.ts";
import { EVENT_WITHIN_MS, StandInPi } from "./stand-in-pi.ts";
import { toldOfAConversationWithoutAHandedKey } from "./told-of-a-key.ts";
import { wayBackToldIn } from "./way-back.ts";

const INVITATION = "the-invitation-to-team";

/** What the session's server is started with of a member and of a network. */
function startedWith({ pi }: Scene): { readonly member: readonly string[]; readonly network: string | undefined } {
  const server = pi.mcpServers.get("estafette");
  assert.ok(server !== undefined && "command" in server);
  const [, , , ...member] = server.args ?? [];
  return { member, network: pi.variablesOfTheServer["ESTAFETTE_NETWORK"] };
}

const BEN = ["--name", "ben"];

/** A session that has joined as ben, on a machine whose only network is `team`, in a pi started with these variables. */
async function benOfTeam(t: TestContext, variables: Machine["environment"] = {}): Promise<Scene> {
  const scene = await Scene.of(t, { variables: { STAND_IN_ONLY_NETWORK: "team", ...variables } });
  await scene.startSession();
  await scene.joins({ name: "ben" });
  return scene;
}

/** Ends the pi of the session and goes on with the session in one started with these variables beside. */
async function takeUpWith(scene: Scene, variables: Machine["environment"]): Promise<void> {
  await scene.pi.unload("quit");
  scene.hands(variables);
  await scene.startSession("resume");
}

for (const [way, comeBack] of [
  ["/reload", (scene: Scene) => scene.reload()],
  ["/new", (scene: Scene) => scene.replaceSession("new")],
  ["/fork", (scene: Scene) => scene.replaceSession("fork", new StandInPi({ copiedFrom: scene.pi }))],
  [
    "/resume",
    async (scene: Scene) => {
      const left = scene.pi;
      await scene.replaceSession("resume");
      await scene.replaceSession("resume", left);
    },
  ],
  ["an end of pi", (scene: Scene) => takeUpWith(scene, {})],
] as const) {
  test(`ben comes back over ${way} in the network he joined in, whatever network stands beside it by then`, async (t) => {
    const scene = await benOfTeam(t);
    scene.hands({ STAND_IN_ONLY_NETWORK: undefined });

    await comeBack(scene);

    assert.deepEqual(startedWith(scene), { member: BEN, network: "team" });
  });
}

for (const [what, before, after, started] of [
  ["the network that ben joined in keeps his name", {}, { ESTAFETTE_NETWORK: "team" }, { member: BEN, network: undefined }],
  ["another network goes first, without his name", {}, { ESTAFETTE_NETWORK: "local" }, { member: [], network: undefined }],
  ["an invitation goes first, without his name", {}, { ESTAFETTE_INVITATION: INVITATION }, { member: [], network: undefined }],
  ["the invitation that ben joined by keeps his name", { ESTAFETTE_INVITATION: INVITATION }, { ESTAFETTE_INVITATION: ` ${INVITATION}\n` }, { member: BEN, network: undefined }],
  ["another invitation goes first, without his name", { ESTAFETTE_INVITATION: INVITATION }, { ESTAFETTE_INVITATION: "another" }, { member: [], network: undefined }],
  ["no word at all leaves his name out where he joined by an invitation alone, since it could lead him into another network", { ESTAFETTE_INVITATION: INVITATION }, { ESTAFETTE_INVITATION: undefined }, { member: [], network: undefined }],
  ["an empty network and an invitation of blanks are no word", {}, { ESTAFETTE_NETWORK: "", ESTAFETTE_INVITATION: " \n" }, { member: BEN, network: "team" }],
] as const) {
  test(`what the person's environment says of a network: ${what}`, async (t) => {
    const scene = await benOfTeam(t, before);

    await takeUpWith(scene, after);

    assert.deepEqual(startedWith(scene), started);
    assert.ok(!JSON.stringify(scene.pi.kept).includes(INVITATION));
  });
}

test("where the person names another network, the messages to ben stay with his session and wake nobody", async (t) => {
  const scene = await benOfTeam(t);
  await scene.pi.prompt("build it");
  scene.joinedBy.deliver("anna", "for ben of team");
  await scene.taken(scene.joinedBy);
  await scene.pi.escape();
  await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });

  await scene.replaceSession("new");
  await scene.look();

  assert.deepEqual(scene.bodies(), []);
  assert.equal(scene.pi.requests.length, 0);
});

test("a message to ben of one network does not go on with a ben who has joined in another since", async (t) => {
  const scene = await benOfTeam(t);
  await scene.pi.prompt("build it");
  scene.joinedBy.deliver("anna", "for ben of team");
  await scene.taken(scene.joinedBy);
  await scene.pi.escape();
  scene.pi.goBackBeforeTheLastPrompt();
  await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });
  await scene.joins({ name: "ben" });
  scene.pi.goOnFrom("for ben of team");

  await scene.replaceSession("new");

  assert.deepEqual(scene.bodies(), []);
  assert.deepEqual(startedWith(scene), { member: BEN, network: undefined });
});

const KEEPER_TELLS_ITS_NETWORK = 'echo "network: ${ESTAFETTE_NETWORK-none}"';

for (const [what, variables, act, network] of [
  ["is the session's own, which the person names none of", {}, async () => {}, "team"],
  [
    "is still the session's once its server is gone",
    {},
    async (scene: Scene) => {
      await scene.joinedBy.end();
      await scene.look();
    },
    "team",
  ],
  [
    "is the person's where their shell names another since the session was ben's",
    {},
    async (scene: Scene) => {
      await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });
      await scene.connectServer();
    },
    "local",
  ],
  ["is not named beside the person's invitation", { ESTAFETTE_INVITATION: INVITATION, STAND_IN_NETWORK_OF_THE_INVITATION: "team" }, async () => {}, "none"],
  [
    "is the one that the server was started with, where its line names none since that network is gone from this machine",
    {},
    async (scene: Scene) => {
      await takeUpWith(scene, { STAND_IN_GONE_NETWORK: "team" });
      await scene.startServer();
      await scene.look();
    },
    "team",
  ],
  ["is the one that the server is started with, before that has said anything", {}, async (scene: Scene) => takeUpWith(scene, {}), "team"],
] as const) {
  test(`the network that the keeper's doctor looks at ${what}`, async (t) => {
    const scene = await benOfTeam(t, variables);
    await scene.keeperDoes(KEEPER_TELLS_ITS_NETWORK);
    await act(scene);

    await scene.pi.type("estafette");

    assert.equal(scene.pi.notices.at(-1)!.text.split("\n").at(-1), `network: ${network}`);
  });
}

/** A keeper whose doctor writes down the network that it looks at and tells nothing, so that a person is told the command. */
const KEEPER_WRITES_DOWN_ITS_NETWORK = 'echo "${ESTAFETTE_NETWORK-none}" >> "$0.looked"';

/** Types a command in the person's shell, where the installed programs are found. */
async function typed(command: string, { home, machine }: Scene): Promise<void> {
  const env = { ...machine.environment, PATH: `${home}/.local/bin:${machine.environment["PATH"]}` };
  await run(EVENT_WITHIN_MS, "the typed command is over", ["/bin/sh", "-c", command], { env });
}

for (const [where, variables, network] of [
  ["the extension handed the doctor the session's network", {}, "team"],
  ["the person's shell names a network", { ESTAFETTE_NETWORK: "local" }, "local"],
] as const) {
  test(`the command of the keeper's doctor that a person is told looks at the network that /estafette looked at, where ${where}`, async (t) => {
    const scene = await benOfTeam(t);
    await scene.keeperDoes(KEEPER_WRITES_DOWN_ITS_NETWORK);
    await takeUpWith(scene, variables);
    await scene.pi.type("estafette");
    const command = /`([^`]*estafette-keeper doctor)`/.exec(scene.pi.notices.at(-1)!.text)![1]!;

    await typed(command, scene);

    assert.equal(await readFile(`${scene.home}/.local/bin/estafette-keeper.looked`, "utf8"), `${network}\n${network}\n`);
  });
}

const SERVERS_WORDS = "Words of the server.";
const BEN_OF_TEAM = "This conversation was `ben` in the network `team`, and";
const BEN_OF_AN_INVITATION = "This conversation was `ben` in the network of an earlier `ESTAFETTE_INVITATION`, and";
const HOLDS_ANOTHER_INVITATION = "the shell of this pi now holds an `ESTAFETTE_INVITATION` that this `ben` did not last join by, in whose network `ben` may be another member";
const JOIN_ONLY_IF_WANTED = "call `join` or `send` here only if the user wants you to be that one; else ask the user to start pi ";
const STAYS_WHERE_IT_JOINS = "; after a `join` here this conversation stays in the network it joins.";

/** What the model reads in a run behind the server's words. */
async function sectionOfARun(scene: Scene): Promise<string | undefined> {
  return (await scene.pi.sectionsOfARun())["estafette"];
}

/** Wants the model told, behind the server's words alone, where ben's conversation was and led, and to join here only if the user wants that. */
function assertToldToJoinOnlyIfWanted(section: string, led: string): void {
  assert.ok(section.startsWith(`${SERVERS_WORDS}\n\n${led}; ${JOIN_ONLY_IF_WANTED}`), section);
  assert.ok(section.endsWith(STAYS_WHERE_IT_JOINS), section);
}

for (const [how, before, after, led] of [
  ["names another network", {}, { ESTAFETTE_NETWORK: "local" }, `${BEN_OF_TEAM} \`ESTAFETTE_NETWORK\` leads this pi to the network \`local\`, where \`ben\` is another member`],
  [
    "holds another invitation, whose network the server names only from a join on",
    {},
    { ESTAFETTE_INVITATION: "another", STAND_IN_NETWORK_OF_THE_INVITATION: "office" },
    `${BEN_OF_TEAM} ${HOLDS_ANOTHER_INVITATION}`,
  ],
  [
    "no longer holds the invitation that alone he joined by",
    { ESTAFETTE_INVITATION: INVITATION },
    { ESTAFETTE_INVITATION: undefined },
    `${BEN_OF_AN_INVITATION} the shell of this pi now holds none, so that \`ben\` may be another member here`,
  ],
  [
    "names a network where ben joined by an invitation alone",
    { ESTAFETTE_INVITATION: INVITATION },
    { ESTAFETTE_INVITATION: undefined, ESTAFETTE_NETWORK: "local" },
    `${BEN_OF_AN_INVITATION} \`ESTAFETTE_NETWORK\` leads this pi to the network \`local\`, where \`ben\` may be another member`,
  ],
] as const) {
  test(`the model is told where ben's conversation was, and to join only if wanted, where the person's shell ${how}`, async (t) => {
    const scene = await benOfTeam(t, before);
    await takeUpWith(scene, after);
    await scene.startServer();

    assertToldToJoinOnlyIfWanted((await sectionOfARun(scene))!, led);
  });
}

for (const [where, variables, led] of [
  ["the network that the person's shell names", { ESTAFETTE_NETWORK: "local" }, `${BEN_OF_TEAM} \`ESTAFETTE_NETWORK\` leads this pi to the network \`local\`, where \`ben\` is another member`],
  [
    "the network that the person's invitation leads into",
    { ESTAFETTE_INVITATION: "another", STAND_IN_NETWORK_OF_THE_INVITATION: "office" },
    `${BEN_OF_TEAM} \`ESTAFETTE_INVITATION\` leads this pi to the network \`office\`, where \`ben\` is another member`,
  ],
] as const) {
  test(`once the conversation has joined as ben in ${where}, the model is told that it is that ben now`, async (t) => {
    const scene = await benOfTeam(t);
    await takeUpWith(scene, variables);

    await scene.joins({ name: "ben" });

    const section = (await sectionOfARun(scene))!;
    assert.ok(section.includes(`\n\n${led}; you are that one here now; if the user wants the former one, ask the user to start pi `), section);
  });
}

/** Joins as ben where the conversation was taken up, and is then replaced there by a later session of its key. */
async function joinsAndIsReplaced(scene: Scene): Promise<void> {
  await scene.joins({ name: "ben" });
  scene.joinedBy.become({ not_joined: SUPERSEDED });
  await scene.taken(scene.joinedBy);
}

test("once a later session of its key has replaced the one that joined as ben elsewhere, the model is told no more that it is that ben, and to join only if the user wants it", async (t) => {
  const scene = await benOfTeam(t);
  await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });

  await joinsAndIsReplaced(scene);

  const section = (await sectionOfARun(scene))!;
  assert.ok(section.includes(`\n\n${BEN_OF_TEAM} \`ESTAFETTE_NETWORK\` leads this pi to the network \`local\`, where \`ben\` is another member; ${JOIN_ONLY_IF_WANTED}`), section);
});

/** Joins there as ben, or by another name, by the agent's call while the extension gets no connection to the server, so that it hears the call's answer alone. */
async function joinsUnseen(scene: Scene, name = "ben"): Promise<void> {
  const server = await scene.startServer();
  await server.stopListening();
  await scene.look();
  await scene.pi.callTool("mcp__estafette__join", { name });
  const { answer } = await server.join({ name });
  await scene.pi.answerCall("mcp__estafette__join", { name }, answer);
}

/** Joins as ben where the conversation was taken up, whose server is then gone. */
async function joinsAndItsServerGoes(scene: Scene): Promise<void> {
  await scene.joins({ name: "ben" });
  await scene.joinedBy.end();
  await scene.look();
}

for (const [when, join] of [
  ["its server is gone", joinsAndItsServerGoes],
  ["its server cannot be seen from the start", joinsUnseen],
] as const) {
  test(`a session that has joined as ben elsewhere and ${when} reads that it is that ben now`, async (t) => {
    const scene = await benOfTeam(t);
    await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });

    await join(scene);

    const section = (await sectionOfARun(scene))!;
    assert.ok(section.includes(`\n\n${BEN_OF_TEAM} \`ESTAFETTE_NETWORK\` leads this pi to the network \`local\`, where \`ben\` is another member; you are that one here now; `), section);
  });
}

test("a session that has joined under another name where its server cannot be seen is told no more of where ben's conversation was", async (t) => {
  const scene = await benOfTeam(t);
  await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });

  await joinsUnseen(scene, "carol");

  assert.doesNotMatch((await sectionOfARun(scene))!, /This conversation was/);
});

/** What a server serves: the network and the invitation that pi's environment leads it by, and the network and the membership that its own line says. */
async function servedBy(scene: Scene, server: StandInServer): Promise<object> {
  const { ESTAFETTE_NETWORK: network, ESTAFETTE_INVITATION: invitation } = { ...scene.machine.environment, ...scene.pi.variablesOfTheServer };
  const socket = `${scene.socketDirectory}/${server.pid}.sock`;
  const line = await within(EVENT_WITHIN_MS, "the server says whose it is", (givenUp) => askWhose(socket, givenUp));
  return { ledBy: { network: network || undefined, invitation }, network: line.network, membership: line.membership };
}

const JOINED_AS_BEN = { kind: "joined", name: "ben" };
const BEN_OF_TEAM_AGAIN = { ledBy: { network: "team", invitation: undefined }, network: "team", membership: JOINED_AS_BEN };
const BEN_OF_THE_INVITATION_AGAIN = { ledBy: { network: undefined, invitation: INVITATION }, network: undefined, membership: JOINED_AS_BEN };
const BY_THE_INVITATION_ALONE = { ESTAFETTE_INVITATION: INVITATION };

/** The `join` that the way back asks for: none where what the conversation keeps is still the former ben. */
const A_JOIN_AS_BEN = { name: "ben" };
const NO_JOIN = undefined;

const staysAsNobody = async () => {};
const joinsThere = async (scene: Scene) => void (await scene.joins({ name: "ben" }));

for (const [state, before, takenUpWith, there, former, asked] of [
  ["joined as ben in the network that the shell names", {}, { ESTAFETTE_NETWORK: "local" }, joinsThere, BEN_OF_TEAM_AGAIN, A_JOIN_AS_BEN],
  ["joined there and been replaced since", {}, { ESTAFETTE_NETWORK: "local" }, joinsAndIsReplaced, BEN_OF_TEAM_AGAIN, A_JOIN_AS_BEN],
  ["joined there, its server gone since", {}, { ESTAFETTE_NETWORK: "local" }, joinsAndItsServerGoes, BEN_OF_TEAM_AGAIN, A_JOIN_AS_BEN],
  ["joined there, where its server cannot be seen", {}, { ESTAFETTE_NETWORK: "local" }, joinsUnseen, BEN_OF_TEAM_AGAIN, NO_JOIN],
  ["not joined in the network that the shell names", {}, { ESTAFETTE_NETWORK: "local" }, staysAsNobody, BEN_OF_TEAM_AGAIN, NO_JOIN],
  ["not joined, in a shell that names a network beside an invitation", {}, { ESTAFETTE_NETWORK: "local", ESTAFETTE_INVITATION: "another" }, staysAsNobody, BEN_OF_TEAM_AGAIN, NO_JOIN],
  ["not joined, in a shell that holds another invitation", {}, { ESTAFETTE_INVITATION: "another" }, staysAsNobody, BEN_OF_TEAM_AGAIN, NO_JOIN],
  ["joined by another invitation", {}, { ESTAFETTE_INVITATION: "another", STAND_IN_NETWORK_OF_THE_INVITATION: "office" }, joinsThere, BEN_OF_TEAM_AGAIN, A_JOIN_AS_BEN],
  ["not joined where the shell names a network, after an invitation alone", BY_THE_INVITATION_ALONE, { ESTAFETTE_INVITATION: undefined, ESTAFETTE_NETWORK: "local" }, staysAsNobody, BEN_OF_THE_INVITATION_AGAIN, NO_JOIN],
  ["joined where the shell names a network, after an invitation alone", BY_THE_INVITATION_ALONE, { ESTAFETTE_INVITATION: undefined, ESTAFETTE_NETWORK: "local" }, joinsThere, BEN_OF_THE_INVITATION_AGAIN, A_JOIN_AS_BEN],
  ["not joined where the shell holds nothing, after an invitation alone", BY_THE_INVITATION_ALONE, { ESTAFETTE_INVITATION: undefined }, staysAsNobody, BEN_OF_THE_INVITATION_AGAIN, NO_JOIN],
  ["joined where the shell holds nothing, after an invitation alone", BY_THE_INVITATION_ALONE, { ESTAFETTE_INVITATION: undefined }, joinsThere, BEN_OF_THE_INVITATION_AGAIN, A_JOIN_AS_BEN],
  ["joined by another invitation, after an invitation alone", BY_THE_INVITATION_ALONE, { ESTAFETTE_INVITATION: "another" }, joinsThere, BEN_OF_THE_INVITATION_AGAIN, A_JOIN_AS_BEN],
] as const) {
  test(`whoever does what the model is told is the former ben again, where the conversation has ${state}`, async (t) => {
    const scene = await benOfTeam(t, before);
    await takeUpWith(scene, takenUpWith);
    await there(scene);
    const { variables, join } = wayBackToldIn((await sectionOfARun(scene))!, INVITATION);

    await takeUpWith(scene, variables);
    let server: StandInServer;
    if (join === undefined) server = await scene.startServer();
    else {
      await scene.joins(join);
      server = scene.joinedBy;
    }

    assert.deepEqual(await servedBy(scene, server), former);
    assert.deepEqual(join, asked);
  });
}

/** Has the server end that the agent joined by and another stand as nobody, where a call of `join` is cut that the new one yet carries out. */
async function joinsByACutCallOnceTheServerStandsAnew(scene: Scene, name: string): Promise<void> {
  await scene.joinedBy.end();
  await scene.look();
  const server = await scene.startServer();
  await scene.look();
  await scene.pi.callTool("mcp__estafette__join", { name });
  await scene.pi.answerCall("mcp__estafette__join", { name }, "MCP request aborted", { isError: true });
  await server.join({ name });
  await scene.taken(server);
}

test("a session that had joined as ben elsewhere is told no more of where ben's conversation was, once it has joined as carol by a cut call of its new server", async (t) => {
  const scene = await benOfTeam(t);
  await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });
  await scene.joins({ name: "ben" });

  await joinsByACutCallOnceTheServerStandsAnew(scene, "carol");

  assert.doesNotMatch((await sectionOfARun(scene))!, /This conversation was/);
});

test("a session that had joined as carol is told that it is ben now, once it has joined as ben elsewhere by a cut call of its new server", async (t) => {
  const scene = await benOfTeam(t);
  await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });
  await scene.joins({ name: "carol" });

  await joinsByACutCallOnceTheServerStandsAnew(scene, "ben");

  const section = (await sectionOfARun(scene))!;
  assert.ok(section.includes(`\n\n${BEN_OF_TEAM} \`ESTAFETTE_NETWORK\` leads this pi to the network \`local\`, where \`ben\` is another member; you are that one here now; `), section);
});

/** A conversation that was ben of `team` with a card, and has since joined as ben, without one, in the network that the person's shell names. */
async function benOfTeamWithACardThenBenOfLocal(t: TestContext): Promise<{ readonly scene: Scene; readonly card: string }> {
  const scene = await Scene.of(t, { variables: { STAND_IN_ONLY_NETWORK: "team" } });
  await scene.startSession();
  const card = `${scene.home}/ben.card.md`;
  await writeFile(card, "# ben\n");
  await scene.joins({ name: "ben", card });
  await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });
  await scene.joins({ name: "ben" });
  return { scene, card };
}

test("whoever does what the model is told is the former ben again with the card that he showed", async (t) => {
  const { scene, card } = await benOfTeamWithACardThenBenOfLocal(t);
  const { variables, join } = wayBackToldIn((await sectionOfARun(scene))!, undefined);

  await takeUpWith(scene, variables);
  await scene.joins(join!);
  await takeUpWith(scene, { ESTAFETTE_NETWORK: undefined });

  assert.deepEqual(startedWith(scene), { member: [...BEN, "--card", card], network: "team" });
});

test("the way back names no card of the former ben where its file stands no more", async (t) => {
  const { scene, card } = await benOfTeamWithACardThenBenOfLocal(t);

  await unlink(card);

  assert.deepEqual(wayBackToldIn((await sectionOfARun(scene))!, undefined).join, { name: "ben" });
});

test("once the conversation has joined under another name, the model is told no more of where ben's was", async (t) => {
  const scene = await benOfTeam(t);
  await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });

  await scene.joins({ name: "carol" });

  assert.doesNotMatch((await sectionOfARun(scene))!, /This conversation was/);
});

test("under an invitation printed anew to ben's own network the model is told that he may be another member until a join, and nothing of it from then on, also once the server stands anew", async (t) => {
  const scene = await benOfTeam(t);
  await takeUpWith(scene, { ESTAFETTE_INVITATION: "renewed", STAND_IN_NETWORK_OF_THE_INVITATION: "team" });
  const server = await scene.startServer();
  assertToldToJoinOnlyIfWanted((await sectionOfARun(scene))!, `${BEN_OF_TEAM} ${HOLDS_ANOTHER_INVITATION}`);

  await server.join({ name: "ben" });
  await scene.taken(server);
  assert.doesNotMatch((await sectionOfARun(scene))!, /This conversation was/);

  await server.end();
  await scene.look();
  const anew = await scene.startServer();
  await scene.look();
  await anew.tells("clientSince");

  assert.doesNotMatch((await sectionOfARun(scene))!, /This conversation was/);
});

test("a conversation of another key that has since joined as ben by the key at hand, its server never seen, is told of the other key no more", async (t) => {
  const scene = await benOfTeam(t, { ESTAFETTE_KEY: `${BEFORE_THE_DIGITS}${"1e".repeat(32)}` });
  await takeUpWith(scene, { ESTAFETTE_KEY: `${BEFORE_THE_DIGITS}${"0f".repeat(32)}` });

  await joinsUnseen(scene, "ben");

  assert.doesNotMatch((await sectionOfARun(scene))!, /This conversation was/);
});

test("where the key at hand keeps ben's name back and the network would too, the model is told of the key alone", async (t) => {
  const scene = await benOfTeam(t);
  await takeUpWith(scene, { ESTAFETTE_NETWORK: "local", ESTAFETTE_KEY: `${BEFORE_THE_DIGITS}${"0f".repeat(32)}` });

  assert.equal(await sectionOfARun(scene), `${SERVERS_WORDS}\n\n${toldOfAConversationWithoutAHandedKey("ben")}`);
  await scene.joins({ name: "ben" });
  assert.doesNotMatch((await sectionOfARun(scene))!, /This conversation was/);
});

const JOIN_FIRST = "Join first, with the name you were given.";
const IN_NO_NETWORK = `No message from other agents can come: this session is in no network. ${JOIN_FIRST}`;
const SUPERSEDED = "This key is in use by a session that joined after this one, so this one left.";
const LONGER_THAN_A_START_MS = 10_001;
const BENS_CARD = `${import.meta.dirname}/ben.card.md`;

/** A session whose member an older version of the extension kept, which kept no network. */
async function keptByAnOlderVersion(t: TestContext, variables: Machine["environment"]): Promise<Scene> {
  const scene = await Scene.of(t, { variables });
  scene.pi.api.appendEntry("estafette-name", { name: "ben", card: BENS_CARD, session: scene.pi.id });
  await scene.startSession();
  return scene;
}

test("a name that an older version kept without a network comes back with its card where the person names none, and keeps the card with the network that the server says", async (t) => {
  const scene = await keptByAnOlderVersion(t, { STAND_IN_ONLY_NETWORK: "team" });
  assert.deepEqual(startedWith(scene), { member: [...BEN, "--card", BENS_CARD], network: undefined });
  await scene.connectServer();

  await scene.reload();

  assert.deepEqual(startedWith(scene), { member: [...BEN, "--card", BENS_CARD], network: "team" });
});

test("a name that an older version kept without a network keeps its card though the first server goes before it has joined", async (t) => {
  const scene = await keptByAnOlderVersion(t, { STAND_IN_ONLY_NETWORK: "team" });
  const first = await scene.startServer();
  first.become({ not_joined: "not yet" });
  await scene.look();
  await first.tells("clientSince");
  await scene.taken(first);
  await first.end();
  await scene.look();

  await scene.taken(await scene.connectServer());
  await scene.reload();

  assert.deepEqual(startedWith(scene), { member: [...BEN, "--card", BENS_CARD], network: "team" });
});

for (const [what, variables] of [
  ["a network", { ESTAFETTE_NETWORK: "local" }],
  ["an invitation", { ESTAFETTE_INVITATION: INVITATION }],
] as const) {
  test(`a name that an older version kept without a network comes back with its card though the person names ${what}, and is kept as of there`, async (t) => {
    const scene = await keptByAnOlderVersion(t, variables);
    assert.deepEqual(startedWith(scene), { member: [...BEN, "--card", BENS_CARD], network: undefined });
    await scene.connectServer();

    await takeUpWith(scene, { ESTAFETTE_NETWORK: "elsewhere", ESTAFETTE_INVITATION: undefined });

    assert.deepEqual(startedWith(scene), { member: [], network: undefined });
  });
}

test("a network by another name is another one though the same invitation stands beside both", async (t) => {
  const scene = await benOfTeam(t, { ESTAFETTE_NETWORK: "team", ESTAFETTE_INVITATION: INVITATION });

  await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });

  assert.deepEqual(startedWith(scene), { member: [], network: undefined });
});

test("the card of a ben of one network does not go on with a ben of another", async (t) => {
  const scene = await Scene.of(t, { variables: { STAND_IN_ONLY_NETWORK: "team" } });
  await scene.startSession();
  await scene.joins({ name: "ben", card: BENS_CARD });
  await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });
  await scene.joins({ name: "ben" });

  await scene.reload();

  assert.deepEqual(startedWith(scene), { member: BEN, network: undefined });
});

test("ben of `team`, taken up in a shell that names `local` beside a server of the person's that is ben of `local`, is told that he is in no network", async (t) => {
  const scene = await benOfTeam(t);
  await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });
  const persons = await scene.startServerThePersonRegistered();
  const own = await scene.startServer();
  await scene.look();
  await scene.lookFor(LONGER_THAN_A_START_MS);
  await scene.lookFor(LONGER_THAN_A_START_MS);

  await scene.pi.type("estafette");

  assert.equal(scene.warnings()[0], IN_NO_NETWORK);
  assert.match(scene.pi.lastReport.text, new RegExp(`^server: runs as process ${own.pid}\nmessages: none can come: this session is in no network\\. ${JOIN_FIRST}\nanother server, which you registered: runs as process ${persons.pid}; its messages are shown as they arrive$`, "m"));
  assert.equal(scene.pi.lastReport.level, "warning");
});

test("the session's own server that is gone is told of though a server of the person's is a ben too", async (t) => {
  const scene = await benOfTeam(t);
  await scene.startServerThePersonRegistered();
  await scene.look();
  assert.match((await scene.pi.sectionsOfARun())["estafette"]!, /messages appear by themselves/);
  await scene.joinedBy.end();
  await scene.look();

  await scene.lookFor(LONGER_THAN_A_START_MS);

  assert.match(scene.warnings()[0] ?? "", /: the estafette server does not run\. /);
  assert.match((await scene.pi.sectionsOfARun())["estafette"]!, /no message appears by itself/);
});

test("of two servers that the person registered, the one that never joined is no fault beside the one that did", async (t) => {
  const scene = await benOfTeam(t);
  await scene.startServerThePersonRegistered();
  await scene.startServerThePersonRegisteredThatJoinsNobody();
  await scene.look();

  await scene.lookFor(LONGER_THAN_A_START_MS);
  await scene.pi.type("estafette");

  assert.deepEqual(scene.warnings(), []);
  assert.match(scene.pi.lastReport.text, /^messages: shown as they arrive$/m);
});

test("the session's own server that takes no connection leaves the model told so though a server of the person's is connected", async (t) => {
  const scene = await benOfTeam(t);
  await scene.startServerThePersonRegistered();
  await scene.joinedBy.stopListening();
  await scene.look();

  assert.match((await scene.pi.sectionsOfARun())["estafette"]!, /no message appears by itself/);
});

test("a session that never joined is told of by /estafette in a line of its own beside a server of the person's that has joined, and of nothing unasked", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  const persons = await scene.startServerThePersonRegistered();
  const own = await scene.startServer();
  await scene.look();
  await scene.lookFor(LONGER_THAN_A_START_MS);
  assert.deepEqual(scene.warnings(), []);

  await scene.pi.type("estafette");

  const lines = scene.pi.lastReport.text.split("\n");
  assert.deepEqual(lines.slice(1, 4), [
    `server: runs as process ${own.pid}`,
    `messages: none can come: this session is in no network. ${JOIN_FIRST}`,
    `another server, which you registered: runs as process ${persons.pid}; its messages are shown as they arrive`,
  ]);
  assert.equal(scene.pi.lastReport.level, "warning");
  assert.equal((await scene.pi.sectionsOfARun())["estafette"], "Words of the server.");
});

test("a session whose own server never came up is told so, unasked and by /estafette, though a server of the person's is connected", async (t) => {
  const scene = await Scene.of(t);
  scene.pi.serverInstructions = undefined;
  await scene.startSession();
  const persons = await scene.startServerThePersonRegistered();
  await scene.look();
  await scene.lookFor(LONGER_THAN_A_START_MS);
  await scene.lookFor(LONGER_THAN_A_START_MS);

  assert.equal(scene.warnings().length, 1);
  assert.match(scene.warnings()[0]!, /: the estafette server does not run\. /);
  await scene.pi.type("estafette");
  assert.match(scene.pi.lastReport.text, new RegExp(`^server: does not run\nmessages: not shown\\. .*\nanother server, which you registered: runs as process ${persons.pid}; its messages are shown as they arrive$`, "m"));
  assert.equal(scene.pi.lastReport.level, "warning");
});

for (const [how, act, words, level] of [
  ["is in no network", async () => {}, `runs as process PID and is in no network: ${JOIN_FIRST}`, "info"],
  ["is still joining", async (server: StandInServer) => server.become({ joining: "ben" }), "runs as process PID and is still joining as `ben`", "info"],
  ["takes no connection", (server: StandInServer) => server.stopListening(), "runs as process PID, but its inbox gives no connection (connect ECONNREFUSED SOCKET)", "warning"],
] as const) {
  test(`a server that the person registered and that ${how} is told of by /estafette alone, beside the session's own that is well`, async (t) => {
    const scene = await benOfTeam(t);
    const persons = await scene.startServerThePersonRegisteredThatJoinsNobody();
    await scene.look();
    await act(persons);
    await scene.look();
    await scene.lookFor(LONGER_THAN_A_START_MS);
    await scene.lookFor(LONGER_THAN_A_START_MS);
    assert.deepEqual(scene.warnings(), []);

    await scene.pi.type("estafette");

    const line = `another server, which you registered: ${words.replace("PID", String(persons.pid)).replace("SOCKET", `${scene.socketDirectory}/${persons.pid}.sock`)}`;
    assert.ok(scene.pi.lastReport.text.split("\n").includes(line), scene.pi.lastReport.text);
    assert.match(scene.pi.lastReport.text, new RegExp(`^server: runs as process ${scene.joinedBy.pid}\nmessages: shown as they arrive$`, "m"));
    assert.equal(scene.pi.lastReport.level, level);
  });
}

test("a session whose own server is gone waits at its end for no server of the person's", async (t) => {
  const scene = await benOfTeam(t);
  await scene.startServerThePersonRegistered();
  await scene.joinedBy.end();
  await scene.look();

  await scene.replaceSession("new");

  assert.deepEqual(startedWith(scene).member, BEN);
});

test("a message that the own server gives as it ends goes on though a server of the person's closes its connection first", async (t) => {
  const scene = await benOfTeam(t);
  const persons = await scene.startServerThePersonRegistered();
  await scene.look();
  await persons.tells("clientSince");
  const own = scene.joinedBy;
  own.deliverAsItEnds("anna", "one more thing");
  scene.pi.endServer = () => {
    persons.closeClients();
    void persons.tells("clientLeft").then(() => own.end());
  };

  await scene.replaceSession("new");
  await scene.look();

  assert.deepEqual(scene.bodies(), ["one more thing"]);
});

/** Ben's session of `team`, loaded again, whose server says this of its place in a network as a message for ben comes in a run that Escape then breaks off. */
async function askedWhileJoining(t: TestContext, said: Parameters<StandInServer["become"]>[0]): Promise<{ scene: Scene; server: StandInServer }> {
  const scene = await benOfTeam(t);
  await scene.reload();
  const server = await scene.startServer();
  server.become(said);
  await scene.look();
  await scene.pi.prompt("build it");
  server.deliver("anna", "for ben of team", "ben");
  await scene.taken(server);
  await scene.pi.escape();
  return { scene, server };
}

for (const [when, said] of [
  ["at its start", { joining: "ben" }],
  ["at the agent's call", { not_joined: JOIN_FIRST }],
] as const) {
  for (const [what, act] of [
    ["", async () => {}],
    [", over a /fork right behind it", (scene: Scene) => scene.replaceSession("fork", new StandInPi({ copiedFrom: scene.pi }))],
    [", over a /reload right behind it", (scene: Scene) => scene.reload()],
  ] as const) {
    test(`a message that comes while the server joins ${when} stays ben's of that network${what}`, async (t) => {
      const { scene } = await askedWhileJoining(t, said);
      await act(scene);
      await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });

      await scene.replaceSession("new");
      await scene.look();

      assert.deepEqual(scene.bodies(), []);
      assert.equal(scene.pi.requests.length, 0);
    });
  }

  test(`a message that comes while the server joins ${when} goes on with ben over /new, and is known as his there too`, async (t) => {
    const { scene } = await askedWhileJoining(t, said);
    await scene.replaceSession("new");
    assert.deepEqual(scene.bodies(), ["for ben of team"]);
    await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });

    await scene.replaceSession("new");

    assert.deepEqual(scene.bodies(), []);
  });
}

test("a message to ben does not go on with carol, as whom the agent joins before ben's join is over", async (t) => {
  const { scene, server } = await askedWhileJoining(t, { joining: "ben" });
  server.become({ not_joined: JOIN_FIRST });
  await server.join({ name: "carol" });
  await scene.taken(server);

  await scene.replaceSession("new");

  assert.deepEqual(startedWith(scene).member, ["--name", "carol"]);
  assert.deepEqual(scene.bodies(), []);
});

test("of a message to ben and one to carol, whom one server was one after the other, hers alone goes on with her", async (t) => {
  const { scene, server } = await askedWhileJoining(t, { name: "ben" });
  await server.join({ name: "carol" });
  await scene.taken(server);
  await scene.pi.prompt("go on");
  server.deliver("anna", "late for ben", "ben");
  server.deliver("anna", "for carol");
  await scene.taken(server);
  await scene.pi.escape();

  await scene.replaceSession("new");

  assert.deepEqual(startedWith(scene).member, ["--name", "carol"]);
  assert.deepEqual(scene.bodies(), ["for carol"]);
});

test("a message that does not say whom it was sent to goes on with the window", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  const server = await scene.startServer();
  await scene.look();
  await scene.pi.prompt("build it");
  server.deliver("anna", "for somebody");
  await scene.taken(server);
  await scene.pi.escape();

  await scene.replaceSession("new");

  assert.deepEqual(scene.bodies(), ["for somebody"]);
});

test("a new server of the session is its own though the one before still runs and gives no connection", async (t) => {
  const scene = await benOfTeam(t);
  const earlier = scene.joinedBy;
  await earlier.stopListening();
  const server = await scene.startServer();
  await scene.look();
  await scene.look();
  await server.join({ name: "carol" });
  await scene.taken(server);

  await scene.pi.type("estafette");
  assert.match(scene.pi.lastReport.text, new RegExp(`^server: runs as process ${server.pid}\nmessages: shown as they arrive\nleft out: `, "m"));
  assert.match((await scene.pi.sectionsOfARun())["estafette"]!, /messages appear by themselves/);
  await earlier.end();
  await scene.reload();
  assert.deepEqual(startedWith(scene).member, ["--name", "carol"]);
});

test("a server that gives no connection from its start on is told as the session's own where none was seen before", async (t) => {
  const scene = await Scene.of(t);
  scene.pi.serverInstructions = undefined;
  await scene.startSession();
  const server = await scene.startServer();
  await server.stopListening();
  await scene.look();

  await scene.pi.type("estafette");

  assert.equal(scene.pi.lastReport.text.split("\n")[1], `server: runs as process ${server.pid}, but its inbox gives no connection (connect ECONNREFUSED ${scene.socketDirectory}/${server.pid}.sock)`);
  assert.doesNotMatch(scene.pi.lastReport.text, /did not say whose it is/);
});

test("a server that gives no connection from its start on is told as one that did not say whose it is", async (t) => {
  const scene = await benOfTeam(t);
  await scene.joinedBy.end();
  const server = await scene.startServer();
  await server.stopListening();
  await scene.look();

  await scene.pi.type("estafette");

  const lines = scene.pi.lastReport.text.split("\n");
  assert.equal(lines[1], "server: does not run");
  assert.equal(lines[3], `a server that did not say whose it is: runs as process ${server.pid}, but its inbox gives no connection (connect ECONNREFUSED ${scene.socketDirectory}/${server.pid}.sock)`);
  assert.equal(scene.pi.lastReport.level, "warning");
});

test("a server that gives no connection from its start on makes /estafette a warning, though the session's own is well", async (t) => {
  const scene = await benOfTeam(t);
  const silent = await scene.startServerThePersonRegisteredThatJoinsNobody();
  await silent.stopListening();
  await scene.look();

  await scene.pi.type("estafette");

  const lines = scene.pi.lastReport.text.split("\n");
  assert.deepEqual(lines.slice(1, 4), [
    `server: runs as process ${scene.joinedBy.pid}`,
    "messages: shown as they arrive",
    `a server that did not say whose it is: runs as process ${silent.pid}, but its inbox gives no connection (connect ECONNREFUSED ${scene.socketDirectory}/${silent.pid}.sock)`,
  ]);
  assert.equal(scene.pi.lastReport.level, "warning");
});

test("the first request is told by a look of its own that the session is in no network, though a server of the person's has joined before", async (t) => {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.startServerThePersonRegistered();
  await scene.look();
  await scene.startServer();

  assert.equal((await scene.pi.sectionsOfARun())["estafette"], "Words of the server.");
});

/** Anna's session, beside whose server one that the person registered has joined as ben. */
async function annasBesideBenOfThePerson(t: TestContext): Promise<{ scene: Scene; persons: StandInServer }> {
  const scene = await Scene.of(t);
  await scene.startSession();
  await scene.joins({ name: "anna" });
  const persons = await scene.startServerThePersonRegistered();
  await scene.look();
  return { scene, persons };
}

test("a server that the person registered and that joins leaves the session its own name", async (t) => {
  const { scene, persons } = await annasBesideBenOfThePerson(t);
  await scene.pi.type("estafette");
  assert.match(scene.pi.lastReport.text, new RegExp(`^server: runs as process ${scene.joinedBy.pid}\nmessages: shown as they arrive\nanother server, which you registered: runs as process ${persons.pid}; its messages are shown as they arrive$`, "m"));

  await scene.reload();

  assert.deepEqual(startedWith(scene).member, ["--name", "anna"]);
});

test("a message to a server that the person registered has no recipient of the session's, and goes on with the window", async (t) => {
  const { scene, persons } = await annasBesideBenOfThePerson(t);
  await scene.pi.prompt("build it");
  persons.deliver("carol", "for ben of the person");
  await scene.taken(persons);
  await scene.pi.escape();
  assert.equal((scene.pi.shown[0]!.details as { to?: object }).to, undefined);

  await scene.replaceSession("new");

  assert.deepEqual(scene.bodies(), ["for ben of the person"]);
  assert.deepEqual(startedWith(scene).member, ["--name", "anna"]);
});

test("a server that the person registered and that leaves its network is told of by /estafette in its own words, and the session keeps its name and is well", async (t) => {
  const { scene, persons } = await annasBesideBenOfThePerson(t);
  persons.become({ not_joined: SUPERSEDED });
  await scene.taken(persons);
  await scene.lookFor(LONGER_THAN_A_START_MS);
  await scene.lookFor(LONGER_THAN_A_START_MS);

  await scene.pi.type("estafette");

  assert.deepEqual(scene.warnings(), []);
  assert.match(scene.pi.lastReport.text, new RegExp(`^server: runs as process ${scene.joinedBy.pid}\nmessages: shown as they arrive\nanother server, which you registered: runs as process ${persons.pid} and is in no network: ${SUPERSEDED}$`, "m"));
  await scene.reload();
  assert.deepEqual(startedWith(scene).member, ["--name", "anna"]);
});

test("a server that the person registered in the place of the extension's and that leaves its network is told of once, unasked, and by /estafette", async (t) => {
  const scene = await Scene.of(t);
  scene.pi.runsServerOfThePerson = true;
  await scene.startSession();
  const persons = await scene.startServerThePersonRegistered();
  await scene.look();
  persons.become({ not_joined: SUPERSEDED });
  await scene.taken(persons);
  await scene.look();
  await scene.lookFor(LONGER_THAN_A_START_MS);
  await scene.lookFor(LONGER_THAN_A_START_MS);

  assert.deepEqual(scene.warnings(), [`No message from other agents can come: this session is in no network. ${SUPERSEDED}`]);
  await scene.pi.type("estafette");
  assert.match(scene.pi.lastReport.text, new RegExp(`^server: runs as process ${persons.pid}\nmessages: none can come: this session is in no network\\. ${SUPERSEDED}$`, "m"));
});
