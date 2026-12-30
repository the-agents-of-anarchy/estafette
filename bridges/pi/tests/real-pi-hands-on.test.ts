import assert from "node:assert/strict";
import { test } from "node:test";

import { makePipe } from "./bounded.ts";
import { RealHome } from "./real-home.ts";
import { commandOf, EVENT_WITHIN_MS, type Member, type RealPi, STARTED_WITH_THE_KEEPER } from "./real-pi.ts";

/** The ways a person goes on in another session of the same window. */
const WAYS = {
  "/new": (pi: RealPi) => pi.command("new_session"),
  "/clone": (pi: RealPi) => pi.command("clone"),
  "/fork from the first prompt": async (pi: RealPi) => {
    const { messages } = await pi.command<{ messages: { entryId: string }[] }>("get_fork_messages");
    await pi.command("fork", { entryId: messages[0]!.entryId });
  },
  "/resume of the very session": async (pi: RealPi) => pi.command("switch_session", { sessionPath: await pi.sessionFile() }),
} as const;

/** Has a member send ben a message in a run that the person then stops, so that ben's session shows it and his model has not answered it. */
async function leaveUnanswered(pi: RealPi, from: Member, body: string, pipe: string): Promise<void> {
  await makePipe(EVENT_WITHIN_MS, pipe);
  const running = await pi.begin(`call bash {"command":"cat ${pipe}"}`);
  await running("tool_execution_start");
  await pi.holds({ from, to: "ben", body });
  await pi.command("abort");
  await running("agent_settled");
  assert.equal((await pi.bodiesOfPeers()).at(-1), body);
}

test("a message shown in a run that is broken off goes on with the window, once, and wakes the session that takes over", async (t) => {
  const home = await RealHome.of(t);
  const { model } = home;
  const pi = home.startPi();
  await pi.call("mcp__estafette__join", { name: "ben", new: true });
  const anna = await home.member("anna");
  const first = await pi.sessionFile();

  for (const [way, goOn] of Object.entries(WAYS)) {
    await t.test(`over ${way}`, async () => {
      const body = `before ${way}`;
      await leaveUnanswered(pi, anna, body, `${home.path}/tool-${Object.keys(WAYS).indexOf(way)}`);
      const asked = model.requests.length;

      const held = model.holdNext();
      const serverEnded = await pi.serverEndedBy(() => goOn(pi));
      await held.asked(`the message ${body}`);
      const woken = pi.mark();
      held.answer();
      await woken("agent_settled");

      assert.equal(model.requests.length, asked + 1);
      assert.equal(model.requests[asked]!.messages.filter(({ text }) => text.includes(`\n${body}\n`)).length, 1);
      assert.equal((await pi.bodiesOfPeers()).filter((shown) => shown === body).length, 1);
      await anna.hears("ben", serverEnded);
    });
  }

  await t.test("and not once more from the session it was left in", async () => {
    await pi.command("switch_session", { sessionPath: first });
    assert.deepEqual(await pi.bodiesOfPeers(), ["before /new"]);
    await pi.command("new_session");
    assert.deepEqual(await pi.bodiesOfPeers(), []);
  });
});

test("beside a keeper of two networks that each keep a ben, a message goes on with the ben of pi's own network alone, and to no session of another member", async (t) => {
  const home = await RealHome.of(t);
  const { model } = home;
  await home.typeToTheKeeper("network", "create", "local");
  await home.typeToTheKeeper("create", "ben");
  await home.typeToTheKeeper("network", "create", "office");
  const office = home.withVariables({ ESTAFETTE_NETWORK: "office" });
  const others = office.startPi();
  await others.call("mcp__estafette__join", { name: "carol", new: true });
  const carols = await others.sessionFile();
  await others.end();
  const pi = office.startPi();
  await pi.call("mcp__estafette__join", { name: "ben", new: true });
  const bens = await pi.sessionFile();
  const anna = await office.member("anna");
  await leaveUnanswered(pi, anna, "which branch?", `${home.path}/tool`);
  const asked = model.requests.length;

  await t.test("not to carol's session, which comes back as carol", async () => {
    const serverEnded = await pi.serverEndedBy(() => pi.command("switch_session", { sessionPath: carols }));
    await anna.hears("carol", serverEnded);
    await anna.hearsNoMore("ben");
    await pi.server();
    assert.deepEqual(await pi.bodiesOfPeers(), []);
  });

  await t.test("but to the one that takes the place of ben's", async () => {
    const serverEnded = await pi.serverEndedBy(() => pi.command("switch_session", { sessionPath: bens }));
    await anna.hears("ben", serverEnded);
    assert.equal(model.requests.length, asked);
    const held = model.holdNext();
    const secondEnded = await pi.serverEndedBy(() => pi.command("new_session"));
    await held.asked("the message that went on");
    const woken = pi.mark();
    held.answer();
    await woken("agent_settled");

    assert.deepEqual(await pi.bodiesOfPeers(), ["which branch?"]);
    assert.equal(model.requests.length, asked + 1);
    assert.match(await commandOf(await pi.server()), new RegExp(`${STARTED_WITH_THE_KEEPER} --name ben$`));
    await anna.hears("ben", secondEnded);
    await pi.answers({ from: anna, to: "ben", body: "and now?" });
  });
});

/** The ways a script has pi answer a prompt and end, each with what it then reads of an answer `noted`. */
const PRINTS = {
  "pi -p": { flags: ["--print"], read: (printed: string) => printed, answer: "noted\n" },
  "pi --mode json": { flags: ["--mode", "json"], read: speakersOf, answer: ["user", "assistant"] },
  "pi -p --mode json": { flags: ["--print", "--mode", "json"], read: speakersOf, answer: ["user", "assistant"] },
} as const;

/** Gives who spoke each message that a stream of pi's events tells of, in their order. */
function speakersOf(printed: string): string[] {
  const events = printed.trimEnd().split("\n").map((line) => JSON.parse(line) as { type: string; message: { role: string } });
  return events.filter(({ type }) => type === "message_end").map(({ message }) => message.role);
}

for (const [command, { flags, read, answer }] of Object.entries(PRINTS)) {
  test(`\`${command}\` prints the answer to its prompt though a message comes during it, which is kept without a turn`, async (t) => {
    const home = await RealHome.of(t);
    const { model } = home;
    const pi = home.startPi();
    await pi.call("mcp__estafette__join", { name: "ben", new: true });
    await pi.end();
    const anna = await home.member("anna");
    await anna.hearsNoMore("ben");
    const asked = model.requests.length;

    const held = model.holdNext();
    const printed = home.runPi(...flags, "--continue", "how many files are here?");
    await held.asked("the answer that pi prints");
    await anna.sendToTheExtension("ben", "which branch?");
    held.answer();

    assert.deepEqual(read(await printed), answer);
    assert.equal(model.requests.length, asked + 1);
    assert.deepEqual(await home.startPi("--continue").bodiesOfPeers(), ["which branch?"]);
  });
}
