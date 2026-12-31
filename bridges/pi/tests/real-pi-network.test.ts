import assert from "node:assert/strict";
import { rename, writeFile } from "node:fs/promises";
import { test } from "node:test";

import { until } from "./bounded.ts";
import { RealHome } from "./real-home.ts";
import { commandOf, EVENT_WITHIN_MS, leaveUnanswered, type RealPi, STARTED_WITH_THE_KEEPER } from "./real-pi.ts";
import { wayBackToldIn } from "./way-back.ts";

const JOIN = "mcp__estafette__join";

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
    const after = await pi.begin("/estafette");
    const keepers = await after("extension_ui_request", ({ method, message }) => method === "notify" && !/^(program: |No message )/.test(String(message)));
    assert.match(String(keepers["message"]), /^network\tfail\tthere is no network team here/m);
    assert.ok(!(await dave.here()).includes("ben"));
  });
});

test("/estafette has the keeper look at the network that the session is in, though another stands beside it and none is `local`", async (t) => {
  const home = await RealHome.of(t);
  await home.typeToTheKeeper("network", "create", "team");
  const pi = home.startPi();
  await pi.call(JOIN, { name: "ben", new: true });
  await home.typeToTheKeeper("network", "create", "office");
  await pi.server();

  const after = await pi.begin("/estafette");
  await after("extension_ui_request", ({ method }) => method === "notify");
  const { message } = await after("extension_ui_request", ({ method }) => method === "notify");

  assert.match(String(message), /^network\s+pass\b/m);
  assert.doesNotMatch(String(message), /several networks/);
});

const TAKE_OUT_THE_SERVER_OF_A_NETWORK = "A server that was registered by hand with a network's name no longer starts; `pi mcp remove estafette`, then `/reload`.";

test("whoever registered the server with a network's name is told the way out by /estafette, and is well after it", async (t) => {
  const home = await RealHome.of(t);
  await home.runPi("mcp", "add", "--exposure", "direct", "estafette", "--", home.installedProgram, "mcp", "local");
  const pi = home.startPi();

  const { message } = await pi.tells("/estafette says that the server does not run", ({ message }) => /^server: does not run$/m.test(message));
  assert.ok(message.includes(TAKE_OUT_THE_SERVER_OF_A_NETWORK), message);
  await home.runPi("mcp", "remove", "estafette");
  await pi.begin("/reload-now");
  await pi.server();

  assert.match(await pi.call(JOIN, { name: "ben", new: true }), /^{"joined":"ben"[,}]/);
  await pi.tells("/estafette says that messages are shown", ({ message }) => /^messages: shown as they arrive$/m.test(message));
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

  await t.test("where the person names `local`, neither the name nor the message goes there", async () => {
    const inLocal = local.startPi("--continue");
    assert.match(await commandOf(await inLocal.server()), new RegExp(`${STARTED_WITH_THE_KEEPER}$`));
    const told = "No message from other agents can come: this session is in no network. ";
    await until(EVENT_WITHIN_MS, "the person is told that no message can come", () => inLocal.told.includes(told) || undefined);
    await inLocal.serverEndedBy(() => inLocal.command("new_session"));
    await inLocal.server();
    assert.deepEqual(await inLocal.bodiesOfPeers(), []);
    assert.ok(!(await dave.here()).includes("ben"));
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

/** What the model's last request holds that no person wrote. */
function toldToTheModel({ model }: RealHome): string {
  return model.requests.at(-1)!.messages.filter(({ role }) => role !== "user").map(({ text }) => text).join("\n");
}

test("ben of `team`, who has joined in `local`, is ben of `team` again once the person does what his model is told", async (t) => {
  const home = await RealHome.of(t);
  await home.typeToTheKeeper("network", "create", "team");
  const card = `${home.path}/ben.card.md`;
  await writeFile(card, "# ben\n");
  const first = home.startPi();
  await first.call(JOIN, { name: "ben", new: true, card });
  const file = await first.sessionFile();
  await first.end();
  await home.typeToTheKeeper("network", "create", "local");
  const local = home.withVariables({ ESTAFETTE_NETWORK: "local" });
  await local.typeToTheKeeper("create", "ben");
  const inLocal = local.startPi("--session", file);
  await inLocal.call(JOIN, { name: "ben" });
  await inLocal.prompt("who am I here?");
  const { variables, join } = wayBackToldIn(toldToTheModel(home), undefined);
  await inLocal.end();

  const set = Object.entries(variables).filter((variable): variable is [string, string] => variable[1] !== undefined);
  const again = home.withVariables(Object.fromEntries(set)).startPi("--session", file);
  assert.ok(join !== undefined);
  assert.match(await again.call(JOIN, join), /^{"joined":"ben"[,}]/);

  const anna = await home.withVariables({ ESTAFETTE_NETWORK: "team" }).member("anna");
  const dave = await local.member("dave");
  await anna.hears("ben");
  assert.ok(!(await dave.here()).includes("ben"));
  await again.serverEndedBy(() => again.begin("/reload-now"));
  assert.match(await commandOf(await again.server()), new RegExp(`${STARTED_WITH_THE_KEEPER} --name ben --card ${card}$`));
});

test("ben of `team`, who has joined in `local` and then as carol by a cut `join` of a new server, is told no more of where he was", async (t) => {
  const home = await RealHome.of(t);
  await home.typeToTheKeeper("network", "create", "team");
  const first = home.startPi();
  await first.call(JOIN, { name: "ben", new: true });
  const file = await first.sessionFile();
  await first.end();
  await home.typeToTheKeeper("network", "create", "local");
  const local = home.withVariables({ ESTAFETTE_NETWORK: "local" });
  await local.typeToTheKeeper("create", "ben");
  const dave = await local.member("dave");
  const pi = local.startPi("--session", file);
  await pi.call(JOIN, { name: "ben" });
  const joined = await pi.serverEndedBy(async () => process.kill(await pi.server()));
  assert.match(await pi.call("mcp__estafette__peers", {}), /not_joined/);
  await pi.tells("the extension follows the new server", ({ message }) => message.includes("in no network"));

  const running = await pi.begin(`call ${JOIN} ${JSON.stringify({ name: "carol", new: true })}`);
  await running("tool_execution_start");
  await pi.command("abort");
  await running("agent_settled");
  await dave.hears("carol", joined);
  await pi.prompt("who am I here?");

  assert.doesNotMatch(toldToTheModel(home), /This conversation was/);
});

test("a message that ben's server takes as he is joining stays his where the person then names `local`", async (t) => {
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
