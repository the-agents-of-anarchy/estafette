import assert from "node:assert/strict";
import { rename } from "node:fs/promises";
import { test } from "node:test";

import { until } from "./bounded.ts";
import { RealHome } from "./real-home.ts";
import { commandOf, EVENT_WITHIN_MS, leaveUnanswered, type RealPi, STARTED_WITH_THE_KEEPER } from "./real-pi.ts";

const JOIN = "mcp__estafette__join";
/** Why a test is red as long as it is: nothing says yet whom a message was sent to. */
const UNTIL_THE_PROGRAM_SAYS_WHOM = { todo: "red until each frame of the program names whom it was sent to" };

/** The ways a session of a running pi gets a new server, less the one that also brings a new session. */
const WAYS_BACK = {
  "/reload": (pi: RealPi) => pi.begin("/reload-now"),
  "/resume": async (pi: RealPi) => pi.command("switch_session", { sessionPath: await pi.sessionFile() }),
} as const;

test("a session of `team`, the only network here, stays ben of `team` with his messages once `local` is made beside it", async (t) => {
  const home = await RealHome.of(t);
  const { model } = home;
  await home.typeToTheKeeper("network", "create", "team");
  const pi = home.startPi();
  await pi.call(JOIN, { name: "ben", new: true });
  const anna = await home.member("anna");
  await leaveUnanswered(pi, anna, "which branch?", `${home.path}/tool`);
  await home.typeToTheKeeper("network", "create", "local");
  const local = home.withVariables({ ESTAFETTE_NETWORK: "local" });
  await local.typeToTheKeeper("create", "ben");
  const dave = await local.member("dave");

  await t.test("over /new, whose session is woken for them", async () => {
    const held = model.holdNext();
    const serverEnded = await pi.serverEndedBy(() => pi.command("new_session"));
    await held.asked("the message that went on");
    const woken = pi.mark();
    held.answer();
    await woken("agent_settled");

    await anna.hears("ben", serverEnded);
    assert.deepEqual(await pi.bodiesOfPeers(), ["which branch?"]);
    assert.ok(!(await dave.here()).includes("ben"));
  });

  for (const [way, comeBack] of Object.entries(WAYS_BACK)) {
    await t.test(`over ${way}`, async () => {
      await anna.hears("ben", await pi.serverEndedBy(() => comeBack(pi)));

      assert.ok(!(await dave.here()).includes("ben"));
    });
  }

  await t.test("and once `team` is gone it is in no network, is told why, and `local` sees nobody of it", async () => {
    await leaveUnanswered(pi, anna, "and now?", `${home.path}/second-tool`);
    const networks = `${home.path}/.config/estafette/networks`;
    await rename(`${networks}/team.toml`, `${networks}/team.toml.gone`);
    const held = model.holdNext();
    await pi.serverEndedBy(() => pi.command("new_session"));
    await held.asked("the message that went on with ben");
    held.answer();

    await pi.server();
    const { message } = await pi.askDoctor();
    assert.match(message, /^messages: none can come: this session is in no network\. .*\bteam\b/m);
    assert.ok(!(await dave.here()).includes("ben"));
  });
});

test("ben of `office`, started again by --continue in a shell that names no network, is ben of `office` and not of `local`", async (t) => {
  const home = await RealHome.of(t);
  await home.typeToTheKeeper("network", "create", "local");
  await home.typeToTheKeeper("create", "ben");
  await home.typeToTheKeeper("network", "create", "office");
  const office = home.withVariables({ ESTAFETTE_NETWORK: "office" });
  const local = home.withVariables({ ESTAFETTE_NETWORK: "local" });
  const pi = office.startPi();
  await pi.call(JOIN, { name: "ben", new: true });
  const anna = await office.member("anna");
  const dave = await local.member("dave");
  await leaveUnanswered(pi, anna, "which branch?", `${home.path}/tool`);
  const file = await pi.sessionFile();
  await pi.end();

  await t.test("where the person names `local`, neither the name nor the message goes there", async (under) => {
    const inLocal = local.startPi("--continue");
    assert.match(await commandOf(await inLocal.server()), new RegExp(`${STARTED_WITH_THE_KEEPER}$`));
    const told = "No message from other agents can come: this session is in no network. ";
    await until(EVENT_WITHIN_MS, "the person is told that no message can come", () => inLocal.told.includes(told) || undefined);
    await inLocal.serverEndedBy(() => inLocal.command("new_session"));
    await inLocal.server();
    assert.ok(!(await dave.here()).includes("ben"));
    await under.test("the message", UNTIL_THE_PROGRAM_SAYS_WHOM, async () => assert.deepEqual(await inLocal.bodiesOfPeers(), []));
    await inLocal.end();
  });

  await t.test("where the person names none, he is back in `office`", async () => {
    const started = Date.now();
    const again = home.startPi("--session", file);
    await anna.hears("ben", started);
    assert.ok(!(await dave.here()).includes("ben"));
    await again.answers({ from: anna, to: "ben", body: "good that you are back" });
  });
});

test("a message that ben's server takes as he is joining stays his where the person then names `local`", UNTIL_THE_PROGRAM_SAYS_WHOM, async (t) => {
  const home = await RealHome.of(t);
  await home.typeToTheKeeper("network", "create", "local");
  await home.typeToTheKeeper("network", "create", "office");
  const office = home.withVariables({ ESTAFETTE_NETWORK: "office" });
  const first = office.startPi();
  await first.call(JOIN, { name: "ben", new: true });
  const anna = await office.member("anna");
  await anna.hears("ben");
  const file = await first.sessionFile();
  await first.end();
  const held = home.model.holdNext();
  const again = office.startPi("--session", file);
  await anna.sendUntilTaken("ben", "which branch?");
  await held.asked("the message");
  const stopped = again.mark();
  await again.command("abort");
  await stopped("agent_settled");
  assert.deepEqual(await again.bodiesOfPeers(), ["which branch?"]);
  await again.end();

  const inLocal = home.withVariables({ ESTAFETTE_NETWORK: "local" }).startPi("--session", file);
  await inLocal.server();
  await inLocal.serverEndedBy(() => inLocal.command("new_session"));
  await inLocal.server();

  assert.deepEqual(await inLocal.bodiesOfPeers(), []);
});
