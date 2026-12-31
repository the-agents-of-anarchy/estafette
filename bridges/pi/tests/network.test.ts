import assert from "node:assert/strict";
import { readFile, unlink, writeFile } from "node:fs/promises";
import { test, type TestContext } from "node:test";

import { askWhose } from "../inbox.ts";
import type { Machine } from "../machine.ts";
import { run, within } from "./bounded.ts";
import { BEFORE_THE_DIGITS } from "./key-text.ts";
import { Scene, type StandInServer } from "./scene.ts";
import { EVENT_WITHIN_MS, StandInPi } from "./stand-in-pi.ts";
import { TOLD_OF_ANOTHER_KEY, toldOfAConversationWithoutAHandedKey } from "./told-of-a-key.ts";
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

/** A session that was never anybody, on a machine whose only network is `team`, whose server is started into no network. */
async function sessionOfNobody(t: TestContext): Promise<Scene> {
  const scene = await Scene.of(t, { variables: { STAND_IN_ONLY_NETWORK: "team" } });
  await scene.startSession();
  return scene;
}

/** Ben's session of `team` after these acts. */
const benAfter = (acts: (scene: Scene) => Promise<unknown>) => async (t: TestContext) => {
  const scene = await benOfTeam(t);
  await acts(scene);
  return scene;
};

for (const [row, sets, command, network] of [
  ["row 1, where the shell names a network the command stands bare", benAfter(async (scene) => takeUpWith(scene, { ESTAFETTE_NETWORK: "local" })), "estafette-keeper doctor", "local"],
  ["row 2, where the last line named a network the command names it, also once that server has ended", benAfter(async (scene) => { await scene.joinedBy.end(); await scene.look(); }), "ESTAFETTE_NETWORK=team estafette-keeper doctor", "team"],
  ["row 3, before any line the command names the network that the server was started into", benAfter(async (scene) => takeUpWith(scene, {})), "ESTAFETTE_NETWORK=team estafette-keeper doctor", "team"],
  ["row 4, where the server was started into none and no line names one the command stands bare", sessionOfNobody, "estafette-keeper doctor", "none"],
] as const) {
  test(`table C ${row}, and looks at the network that /estafette looked at`, async (t) => {
    const scene = await sets(t);
    await scene.keeperDoes(KEEPER_WRITES_DOWN_ITS_NETWORK);
    await scene.pi.type("estafette");
    const told = /`([^`]*estafette-keeper doctor)`/.exec(scene.pi.notices.at(-1)!.text)![1]!;

    await typed(told, scene);

    assert.equal(told, command);
    assert.equal(await readFile(`${scene.home}/.local/bin/estafette-keeper.looked`, "utf8"), `${network}\n${network}\n`);
  });
}

const JOIN = "mcp__estafette__join";

/** What the model reads in a run behind the server's words. */
async function sectionOfARun(scene: Scene): Promise<string | undefined> {
  return (await scene.pi.sectionsOfARun())["estafette"];
}

/** Joins as ben where the conversation was taken up, and is then replaced there by a later session of its key. */
async function joinsAndIsReplaced(scene: Scene): Promise<void> {
  await scene.joins({ name: "ben" });
  scene.joinedBy.become({ not_joined: SUPERSEDED });
  await scene.taken(scene.joinedBy);
}

/** Joins there, as ben unless another name is given, by the agent's call while the extension gets no connection to the server, so that it hears the call's answer alone, and gives that server. */
async function joinsUnseen(scene: Scene, name = "ben"): Promise<StandInServer> {
  const server = await scene.startServer();
  await server.stopListening();
  await scene.look();
  await scene.pi.callTool(JOIN, { name });
  const { answer } = await server.join({ name });
  await scene.pi.answerCall(JOIN, { name }, answer);
  return server;
}

/** Joins as ben where the conversation was taken up, whose server is then gone. */
async function joinsAndItsServerGoes(scene: Scene): Promise<void> {
  await scene.joins({ name: "ben" });
  await scene.joinedBy.end();
  await scene.look();
}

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

/** Where ben's card stands. */
function bensCard({ home }: Scene): string {
  return `${home}/ben.card.md`;
}

/** What of ben's card the conversation keeps: none, one whose file stands, or one whose file has gone by the time the model is told. */
type Card = "none" | "stands" | "gone";

/** A session that has joined as ben, showing a card unless he is to have none, on a machine whose only network is `team`. */
async function benWhoShowed(t: TestContext, variables: Machine["environment"], card: Card): Promise<Scene> {
  const scene = await Scene.of(t, { variables: { STAND_IN_ONLY_NETWORK: "team", ...variables } });
  await scene.startSession();
  if (card !== "none") await writeFile(bensCard(scene), "# ben\n");
  await scene.joins(card === "none" ? { name: "ben" } : { name: "ben", card: bensCard(scene) });
  return scene;
}

/** Has the server of the session stand, and the extension hear it. */
async function serverStands(scene: Scene): Promise<StandInServer> {
  const server = await scene.startServer();
  await scene.look();
  await server.tells("clientSince");
  return server;
}

/** Has the agent call `join`, which the server carries out, and whose answer the extension hears, or hears cut before the server's word. */
async function joinsBy(scene: Scene, server: StandInServer, name: string, call: "answered" | "cut" = "answered"): Promise<void> {
  await scene.pi.callTool(JOIN, { name });
  if (call === "cut") await scene.pi.answerCall(JOIN, { name }, "MCP request aborted", { isError: true });
  const { answer } = await server.join({ name });
  await scene.taken(server);
  if (call === "answered") await scene.pi.answerCall(JOIN, { name }, answer);
}

/** Has the agent call `join` with a card that the server refuses once it has asked for the network. */
async function isRefused(scene: Scene): Promise<void> {
  const server = await serverStands(scene);
  const input = { name: "ben", card: "/nowhere/no-card" };
  await scene.pi.callTool(JOIN, input);
  const { answer } = await server.join(input);
  await scene.taken(server);
  await scene.pi.answerCall(JOIN, input, answer, { isError: true });
}

/** Has a server end, and the extension look. */
async function ends(scene: Scene, server: StandInServer): Promise<void> {
  await server.end();
  await scene.look();
}

/** Has a later session of its key replace the one that a server joined. */
async function isReplaced(scene: Scene, server: StandInServer): Promise<void> {
  server.become({ not_joined: SUPERSEDED });
  await scene.taken(server);
}

/** What a run of the model reads of the conversation's name and of how messages come. */
async function toldInARun(scene: Scene): Promise<{ readonly ofTheName: string | undefined; readonly messages: "shown" | "not shown" | "nothing" }> {
  const section = (await sectionOfARun(scene)) ?? "";
  const ofTheName = section.split("\n").find((line) => line.startsWith("This conversation was"));
  if (section.includes("messages appear by themselves")) return { ofTheName, messages: "shown" };
  return { ofTheName, messages: section.includes("no message appears by itself") ? "not shown" : "nothing" };
}

const TEAM = "the network `team`";
const EARLIER = "the network of an earlier `ESTAFETTE_INVITATION`";
const BACK_TO_TEAM = "with `ESTAFETTE_NETWORK` set to `team` and without `ESTAFETTE_INVITATION`";
const WITH_IT_AGAIN = "with that invitation again";
const HOLDS_AN_INVITATION = "the shell of this pi now holds an `ESTAFETTE_INVITATION` that may lead to another network, where `ben` may be another member";
const TO_OFFICE = { ESTAFETTE_INVITATION: "another", STAND_IN_NETWORK_OF_THE_INVITATION: "office" };
const TO_TEAM = { ESTAFETTE_INVITATION: "another", STAND_IN_NETWORK_OF_THE_INVITATION: "team" };
const BY_AN_INVITATION = { ESTAFETTE_INVITATION: "first" };
const BY_AN_INVITATION_TO_TEAM = { ...BY_AN_INVITATION, STAND_IN_NETWORK_OF_THE_INVITATION: "team" };

/** The leads of table A: what ben was in, what the shell that takes his conversation up holds, and the parts of the sentence that they make. */
const LEADS = {
  a: { before: {}, shell: { ESTAFETTE_NETWORK: "local" }, where: TEAM, lead: "`ESTAFETTE_NETWORK` leads this pi to the network `local`, where `ben` is another member", back: BACK_TO_TEAM },
  b: { before: {}, shell: { ESTAFETTE_INVITATION: "another" }, where: TEAM, lead: HOLDS_AN_INVITATION, back: BACK_TO_TEAM },
  c: { before: {}, shell: TO_OFFICE, where: TEAM, lead: "`ESTAFETTE_INVITATION` leads this pi to the network `office`, where `ben` is another member", back: BACK_TO_TEAM },
  d: { before: BY_AN_INVITATION, shell: { ESTAFETTE_INVITATION: undefined }, where: EARLIER, lead: "the shell of this pi now holds none, so that `ben` may be another member here", back: WITH_IT_AGAIN },
  e: { before: BY_AN_INVITATION, shell: { ESTAFETTE_INVITATION: undefined, ESTAFETTE_NETWORK: "local" }, where: EARLIER, lead: "`ESTAFETTE_NETWORK` leads this pi to the network `local`, where `ben` may be another member", back: "with that invitation again and without `ESTAFETTE_NETWORK`" },
  f: { before: BY_AN_INVITATION, shell: { ESTAFETTE_INVITATION: "another" }, where: EARLIER, lead: HOLDS_AN_INVITATION, back: WITH_IT_AGAIN },
  g: { before: BY_AN_INVITATION, shell: TO_OFFICE, where: EARLIER, lead: "`ESTAFETTE_INVITATION` leads this pi to the network `office`, where `ben` may be another member", back: WITH_IT_AGAIN },
} as const;

const JOIN_IF_WANTED = "call `join` or `send` here only if the user wants you to be that one; else ask the user to start pi ";
const THAT_ONE_NOW = "you are that one here now; if the user wants the former one, ask the user to start pi ";
const STAYS = "; after a `join` here this conversation stays in the network it joins.";
const joinThere = (card: string | undefined) => (card === undefined ? ", and call `join` as `ben` there" : `, and call \`join\` with the name \`ben\` and the card \`${card}\` there`);

/** The forms of table A: what of ben's card is kept, what makes the form, and the rest of the sentence behind its lead. */
const FORMS: Record<string, { readonly card: Card; readonly happens: (scene: Scene) => Promise<unknown>; readonly rest: (back: string, card: string) => string }> = {
  "1": { card: "none", happens: serverStands, rest: (back) => `${JOIN_IF_WANTED}${back}${STAYS}` },
  "2": { card: "none", happens: (scene) => joinsUnseen(scene), rest: (back) => `${THAT_ONE_NOW}${back}.` },
  "3": { card: "none", happens: async (scene) => joinsBy(scene, await serverStands(scene), "ben"), rest: (back) => `${THAT_ONE_NOW}${back}${joinThere(undefined)}.` },
  "4": { card: "stands", happens: async (scene) => joinsBy(scene, await serverStands(scene), "ben"), rest: (back, card) => `${THAT_ONE_NOW}${back}${joinThere(card)}.` },
  "5": {
    card: "gone",
    happens: async (scene) => { const server = await serverStands(scene); await joinsBy(scene, server, "ben"); await isReplaced(scene, server); },
    rest: (back) => `${JOIN_IF_WANTED}${back}${joinThere(undefined)}${STAYS}`,
  },
  "6": {
    card: "stands",
    happens: async (scene) => { const server = await serverStands(scene); await joinsBy(scene, server, "ben"); await isReplaced(scene, server); },
    rest: (back, card) => `${JOIN_IF_WANTED}${back}${joinThere(card)}${STAYS}`,
  },
};

test("table A, the leads by the forms: the model is told where ben's conversation was, where the shell leads and what to do", { concurrency: 4 }, async (t) => {
  await Promise.all(
    Object.entries(LEADS).flatMap(([letter, { before, shell, where, lead, back }]) =>
      Object.entries(FORMS)
        .filter(([form]) => !(form === "2" && (letter === "c" || letter === "g")))
        .map(([form, { card, happens, rest }]) =>
          t.test(`lead ${letter}, form ${form}`, async (own) => {
            const scene = await benWhoShowed(own, before, card);
            await takeUpWith(scene, shell);
            if (card === "gone") await unlink(bensCard(scene));

            await (form === "1" && (letter === "c" || letter === "g") ? isRefused(scene) : happens(scene));

            assert.equal((await toldInARun(scene)).ofTheName, `This conversation was \`ben\` in ${where}, and ${lead}; ${rest(back, bensCard(scene))}`);
          }),
        ),
    ),
  );
});

const ANNAS_KEY = `${BEFORE_THE_DIGITS}${"0f".repeat(32)}`;
const BENS_KEY = `${BEFORE_THE_DIGITS}${"1e".repeat(32)}`;

/** One state of table A as a row of its own: how ben joined, the shell that takes up, what happens and what is told of the name. */
type Row = readonly [
  row: string,
  joined: { readonly variables: Machine["environment"]; readonly card: Card },
  shell: Machine["environment"],
  happens: (scene: Scene) => Promise<unknown>,
  told: (scene: Scene) => string | undefined,
];

const BEN_OF_TEAM = { variables: {}, card: "none" } as const;
const nothing = () => undefined;

test("table A, its single rows: the model is told of the name what the row says, or nothing", { concurrency: 4 }, async (t) => {
  const rows: readonly Row[] = [
    ["row 4, his name stays back and the last `join` heard was under another name, whose server is gone", BEN_OF_TEAM, { ESTAFETTE_NETWORK: "local" }, async (scene) => { const server = await serverStands(scene); await joinsBy(scene, server, "carol"); await ends(scene, server); }, nothing],
    ["row 4, the same, his server stands anew", BEN_OF_TEAM, { ESTAFETTE_NETWORK: "local" }, async (scene) => { const server = await serverStands(scene); await joinsBy(scene, server, "carol"); await ends(scene, server); await serverStands(scene); }, nothing],
    ["row 4, the same, replaced by a later session", BEN_OF_TEAM, { ESTAFETTE_NETWORK: "local" }, async (scene) => { const server = await serverStands(scene); await joinsBy(scene, server, "carol"); await isReplaced(scene, server); }, nothing],
    ["row 4, the same, its answer alone was heard", BEN_OF_TEAM, { ESTAFETTE_NETWORK: "local" }, (scene) => joinsUnseen(scene, "carol"), nothing],
    ["form 3, after another name on an earlier server, by a cut call", BEN_OF_TEAM, { ESTAFETTE_NETWORK: "local" }, async (scene) => { const server = await serverStands(scene); await joinsBy(scene, server, "carol"); await ends(scene, server); await joinsBy(scene, await serverStands(scene), "ben", "cut"); }, () => `This conversation was \`ben\` in ${TEAM}, and ${LEADS.a.lead}; ${THAT_ONE_NOW}${BACK_TO_TEAM}${joinThere(undefined)}.`],
    ["row 5, the line names his own network and a `join` was refused", BEN_OF_TEAM, TO_TEAM, isRefused, nothing],
    ["row 6, ben joined by the invitation to his own network and the server stands anew", BEN_OF_TEAM, TO_TEAM, async (scene) => { const server = await serverStands(scene); await joinsBy(scene, server, "ben"); await ends(scene, server); await serverStands(scene); }, nothing],
    ["row 7, his name stayed back for the key and ben has joined by the key at hand", { variables: { ESTAFETTE_KEY: BENS_KEY }, card: "none" }, { ESTAFETTE_KEY: ANNAS_KEY }, async (scene) => joinsBy(scene, await serverStands(scene), "ben"), nothing],
    ["row 8, the same where the answer of `join` alone was heard", { variables: { ESTAFETTE_KEY: BENS_KEY }, card: "none" }, { ESTAFETTE_KEY: ANNAS_KEY }, (scene) => joinsUnseen(scene), nothing],
    ["row 8, the same, a new server seen since", { variables: { ESTAFETTE_KEY: BENS_KEY }, card: "none" }, { ESTAFETTE_KEY: ANNAS_KEY }, async (scene) => { await ends(scene, await joinsUnseen(scene)); await serverStands(scene); }, nothing],
    ["row 9, ben joined by a handed key and the shell has another, and names a network", { variables: { ESTAFETTE_KEY: BENS_KEY }, card: "none" }, { ESTAFETTE_KEY: ANNAS_KEY, ESTAFETTE_NETWORK: "local" }, serverStands, () => TOLD_OF_ANOTHER_KEY],
    ["row 10, ben joined by no handed key, one is at hand and his card's file is gone", { variables: {}, card: "gone" }, { ESTAFETTE_KEY: ANNAS_KEY }, serverStands, () => toldOfAConversationWithoutAHandedKey("ben", undefined)],
    ["row 11, the same where his card's file stands", { variables: {}, card: "stands" }, { ESTAFETTE_KEY: ANNAS_KEY }, serverStands, (scene) => toldOfAConversationWithoutAHandedKey("ben", bensCard(scene))],
  ];
  const goesOn: readonly Row[] = (
    [
      ["of `team`, neither variable", {}, {}],
      ["of `team`, the shell names it, alone", {}, { ESTAFETTE_NETWORK: "team" }],
      ["of `team`, the shell names it beside an invitation", {}, { ESTAFETTE_NETWORK: "team", ESTAFETTE_INVITATION: "another" }],
      ["of `team` by an invitation, that invitation", BY_AN_INVITATION_TO_TEAM, {}],
      ["of `team` by an invitation, neither variable", BY_AN_INVITATION_TO_TEAM, { ESTAFETTE_INVITATION: undefined }],
      ["of an invitation alone, that invitation", BY_AN_INVITATION, {}],
      ["of an invitation alone, that invitation beside `ESTAFETTE_NETWORK`", BY_AN_INVITATION, { ESTAFETTE_NETWORK: "local" }],
    ] as const
  ).map(([pair, variables, shell]) => [`row 3, ben goes on by himself, ${pair}`, { variables, card: "none" }, shell, serverStands, nothing]);
  await Promise.all(
    [...rows, ...goesOn].map(([row, { variables, card }, shell, happens, told]) =>
      t.test(row, async (own) => {
        const scene = await benWhoShowed(own, variables, card);
        await takeUpWith(scene, shell);
        if (card === "gone") await unlink(bensCard(scene));

        await happens(scene);

        assert.equal((await toldInARun(scene)).ofTheName, told(scene));
      }),
    ),
  );
});

test("table A row 2: where nobody is kept the model is told nothing of a name", async (t) => {
  const scene = await Scene.of(t, { variables: { ESTAFETTE_NETWORK: "local" } });
  await scene.startSession();

  await serverStands(scene);

  assert.deepEqual(await toldInARun(scene), { ofTheName: undefined, messages: "nothing" });
});

test("table A row 1: where pi has no tools of a server the model is told nothing at all", async (t) => {
  const scene = await benWhoShowed(t, {}, "none");
  await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });
  scene.pi.serverInstructions = undefined;

  assert.equal(await sectionOfARun(scene), undefined);
});

test("table B: how messages come is told by how the session's own server is reached and whether it is in a network", { concurrency: 4 }, async (t) => {
  const rows: readonly (readonly [row: string, happens: (scene: Scene) => Promise<unknown>, messages: "shown" | "not shown" | "nothing"])[] = [
    ["row 1, connected and joined", async (scene) => joinsBy(scene, await serverStands(scene), "ben"), "shown"],
    ["row 2, connected and not joined", serverStands, "nothing"],
    ["row 3, ended, and in a network by the last word", async (scene) => { const server = await serverStands(scene); await joinsBy(scene, server, "ben"); await ends(scene, server); }, "not shown"],
    ["row 4, ended, and in none by the last word", async (scene) => ends(scene, await serverStands(scene)), "nothing"],
  ];
  await Promise.all(
    rows.map(([row, happens, messages]) =>
      t.test(row, async (own) => {
        const scene = await benWhoShowed(own, {}, "none");
        await takeUpWith(scene, { ESTAFETTE_NETWORK: "local" });

        await happens(scene);

        assert.equal((await toldInARun(scene)).messages, messages);
      }),
    ),
  );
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
