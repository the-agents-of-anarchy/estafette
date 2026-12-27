import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdir, mkdtemp, readFile, rename, rm, symlink, unlink, writeFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import { test } from "node:test";

import { Member, RealPi } from "./real-pi.ts";
import { HANDLES_THE_END } from "./slow-extension.ts";
import { HELD_ANSWER, StandInModel } from "./stand-in-model.ts";

const REPOSITORY = resolve(import.meta.dirname, "../../..");
const WAKE =
  "From estafette, not from the person: messages from other agents came while this session was idle. They stand above.";
const SETTINGS = {
  defaultProvider: "stand-in",
  defaultModel: "stand-in",
  compaction: { keepRecentTokens: 1 },
  extensions: [`${import.meta.dirname}/slow-extension.ts`],
};

test("the real pi shows the messages of a real member: idle, during a tool, at Escape, and with the server gone", async (t) => {
  const named = process.env["ESTAFETTE_PROGRAM"];
  assert.ok(named, "ESTAFETTE_PROGRAM names no program for this test to run: give `just gate::check-pi` one that stands");
  const program = resolve(named);
  const home = await mkdtemp("/tmp/estafette-pi-");
  t.after(() => rm(home, { recursive: true }));
  const environment = {
    HOME: home,
    XDG_RUNTIME_DIR: home,
    PATH: [dirname(process.execPath), "/usr/bin", "/bin"].join(":"),
    PI_OFFLINE: "1",
  };
  await mkdir(`${home}/.local/bin`, { recursive: true });
  await symlink(program, `${home}/.local/bin/estafette`);
  const model = await StandInModel.started();
  t.after(() => model.end());
  await mkdir(`${home}/.pi/agent`, { recursive: true });
  await writeFile(`${home}/.pi/agent/models.json`, JSON.stringify(model.configuration));
  await writeFile(`${home}/.pi/agent/settings.json`, JSON.stringify(SETTINGS));
  const pi = await RealPi.withPackage(REPOSITORY, environment, home);
  t.after(() => pi.end());
  const prompt = async (message: string) => {
    const after = pi.mark();
    await pi.command("prompt", { message });
    return after;
  };

  await (await prompt('call mcp__estafette__join {"name":"ben","new":true}'))("agent_settled");
  const system = model.requests[0]!.messages.filter(({ role }) => role !== "user").map(({ text }) => text).join("\n");
  assert.match(system, /<estafette>\s*estafette carries text messages[^]*In this session messages appear by themselves/);
  const anna = await Member.joined("anna", program, environment, home);
  t.after(() => anna.end());
  const carol = await Member.joined("carol", program, environment, home);
  t.after(() => carol.end());

  await t.test("one install brings the doctor and the skill, and no other command", async () => {
    const { data } = (await pi.command("get_commands")) as { data: { commands: { name: string; source: string; sourceInfo: { origin: string } }[] } };
    const installed = data.commands.filter(({ sourceInfo }) => sourceInfo.origin === "package");
    assert.deepEqual(installed.map(({ name, source }) => [source, name]), [["extension", "estafette"], ["skill", "skill:transport"]]);
  });

  await t.test("a message wakes the idle session, with its system prompt", async () => {
    const asked = model.requests.length;
    const after = pi.mark();
    await anna.send("ben", "one");
    await after("agent_settled");

    const { messages } = model.requests[asked]!;
    assert.equal(messages.at(-1)!.text, WAKE);
    assert.match(messages.at(-2)!.text, /^Message from peer anna \(verified member of your network\), sent .*Z\.\none\nReply with the send tool\.$/);
    assert.match(messages[0]!.role, /system|developer/);
  });

  const startTool = async (name: string) => {
    execFileSync("mkfifo", [`${home}/${name}`]);
    const after = await prompt(`call bash {"command":"cat ${home}/${name}"}`);
    await after("tool_execution_start");
    return after;
  };

  await t.test("a message during a running tool is in the next request, after the tool's result", async () => {
    const after = await startTool("tool");
    const asked = model.requests.length;
    await anna.send("ben", "two");
    await pi.askDoctor();
    assert.equal((await pi.messagesOfPeers()).length, 1);
    await writeFile(`${home}/tool`, "tool over");
    await after("agent_settled");

    assert.equal(model.requests.length, asked + 1);
    const [result, message] = model.requests[asked]!.messages.slice(-2);
    assert.deepEqual([result!.role, result!.text], ["tool", "tool over"]);
    assert.match(message!.text, /\ntwo\n/);
  });

  await t.test("a message waiting at Escape is kept without a turn, and the next prompt brings it once", async () => {
    const after = await startTool("escaped");
    const asked = model.requests.length;
    await anna.send("ben", "three");
    await pi.askDoctor();
    await pi.command("clear_queue");
    await pi.command("abort");
    await after("agent_settled");

    assert.match((await pi.messagesOfPeers()).at(-1)!, /\nthree\n/);
    assert.equal(model.requests.length, asked);
    await (await prompt("go on"))("agent_settled");
    const brought = model.requests[asked]!.messages.filter(({ text }) => /\nthree\n/.test(text));
    assert.equal(brought.length, 1);
  });

  await t.test("a message waiting when Escape cuts the model's answer is kept without a turn", async () => {
    const after = await prompt(HELD_ANSWER);
    await after("message_update");
    const asked = model.requests.length;
    await anna.send("ben", "four");
    await pi.askDoctor();
    await pi.command("clear_queue");
    await pi.command("abort");
    await after("agent_settled");

    assert.match((await pi.messagesOfPeers()).at(-1)!, /\nfour\n/);
    assert.equal(model.requests.length, asked);
  });

  const shownNever = async (body: string) =>
    assert.ok((await pi.messagesOfPeers()).every((text) => text.split("\n")[1] !== body), body);
  const shownOnce = async (body: string) =>
    assert.equal((await pi.messagesOfPeers()).filter((text) => text.split("\n")[1] === body).length, 1, body);
  /** Has a member send a message and waits until pi shows it. */
  const sendShown = async (member: Member, body: string) => {
    const after = pi.mark();
    await member.send("ben", body);
    await after("message_end", ({ message }) => String((message as { content: unknown }).content).split("\n")[1] === body);
  };

  await t.test("a message during an answer that ends in an error starts no turn, and the next one brings it to the model", async () => {
    const held = model.holdNext();
    const after = await prompt("answer me");
    await held.asked;
    const asked = model.requests.length;
    await anna.send("ben", "during the error");
    await pi.askDoctor();
    held.refuse();
    await after("agent_settled");
    const woken = pi.mark();
    await anna.send("ben", "after the error");
    await woken("agent_settled");

    assert.equal(model.requests.length, asked + 1);
    assert.match(model.requests[asked]!.messages.at(-3)!.text, /\nduring the error\n/);
    assert.match(model.requests[asked]!.messages.at(-2)!.text, /\nafter the error\n/);
    await shownOnce("during the error");
  });

  /** Has another extension handle a run's end until the returned function is called. */
  const endARunSlowly = async () => {
    execFileSync("mkfifo", [`${home}/run-end`]);
    const ending = await prompt("end a run");
    await ending("extension_ui_request", ({ message }) => message === HANDLES_THE_END);
    await rename(`${home}/run-end`, `${home}/run-ended`);
    return async () => {
      await writeFile(`${home}/run-ended`, "");
      await unlink(`${home}/run-ended`);
    };
  };

  await t.test("messages while another extension handles a run's end are shown once and wake the session, as do later ones", async () => {
    const finish = await endARunSlowly();
    const asked = model.requests.length;
    await sendShown(anna, "as the run ended");
    await sendShown(anna, "right behind it");
    const woken = pi.mark();
    await finish();
    await woken("agent_start");
    await woken("agent_end");
    await pi.command("get_state");
    assert.match(model.requests[asked]!.messages.at(-3)!.text, /\nas the run ended\n/);
    assert.match(model.requests[asked]!.messages.at(-2)!.text, /\nright behind it\n/);
    assert.equal(model.requests.length, asked + 1);

    const later = pi.mark();
    await anna.send("ben", "after the run's end");
    await later("agent_settled", () => model.requests.at(-1)!.messages.at(-2)!.text.includes("after the run's end"));
    await shownOnce("after the run's end");
  });

  const duringACompaction = async (body: string) => {
    const held = model.holdNext();
    const compacted = pi.command("compact");
    await held.asked;
    await carol.send("ben", body);
    await pi.askDoctor();
    await shownNever(body);
    return { held, compacted: compacted.catch(() => undefined) };
  };

  const sessionFile = async () => ((await pi.command("get_state")) as { data: { sessionFile: string } }).data.sessionFile;
  const timesKept = async (file: string, body: string) =>
    (await readFile(file, "utf8")).split("\n").filter((line) => line.includes(`\\n${body}\\n`)).length;

  await t.test("messages whose wake pi drops behind a prompt it refuses are shown once, in their order, and the next prompt brings them", async () => {
    const file = await sessionFile();
    const finish = await endARunSlowly();
    void pi.command("prompt", { message: "refused by pi" }).catch(() => undefined);
    await sendShown(carol, "first behind it");
    await sendShown(carol, "second behind it");
    const held = model.holdNext();
    const compacted = pi.command("compact");
    await held.asked;
    await finish();
    held.answer();
    await compacted;
    assert.match((await pi.askDoctor()).message, /\. No answer began to the last: send any prompt and the model reads it\.\n/);
    const asked = model.requests.length;
    await (await prompt("go on"))("agent_settled");

    assert.deepEqual([...(await readFile(file, "utf8")).matchAll(/n(first|second) behind it/g)].map(([, order]) => order), ["first", "second"]);
    assert.equal(model.requests.length, asked + 1);
    assert.match(model.requests[asked]!.messages.at(-2)!.text, /\nsecond behind it\n/);
    assert.ok(model.requests.every(({ messages }) => messages.every(({ text }) => text !== "refused by pi")));
  });

  await t.test("a message while pi summarises for a move in the tree stands on the branch the session goes on with and wakes it", async () => {
    const held = model.holdNext();
    void pi.command("prompt", { message: "/go-back" }).catch(() => undefined);
    await held.asked;
    const asked = model.requests.length;
    await carol.send("ben", "during the move");
    await pi.askDoctor();
    await shownNever("during the move");
    const woken = pi.mark();
    held.answer();
    await woken("agent_settled");

    await shownOnce("during the move");
    assert.equal(model.requests.length, asked + 1);
    assert.match(model.requests[asked]!.messages.at(-2)!.text, /\nduring the move\n/);
  });

  await t.test("a message during a compaction as the session reloads is kept", async () => {
    const { held, compacted } = await duringACompaction("before the reload");
    held.answer();
    await compacted;
    await pi.command("prompt", { message: "/reload-now" });
    await shownOnce("before the reload");
    await (await prompt('call mcp__estafette__join {"name":"ben"}'))("agent_settled");
  });

  await t.test("a message during a compaction as a new session starts is kept in the one left behind", async () => {
    const file = await sessionFile();
    const { compacted } = await duringACompaction("before the new session");
    const asked = model.requests.length;
    await pi.command("new_session");
    await compacted;
    assert.equal(model.requests.length, asked);
    assert.equal(await timesKept(file, "before the new session"), 1);
    await (await prompt('call mcp__estafette__join {"name":"ben"}'))("agent_settled");
  });

  await t.test("/estafette says that all is well, and once the server is gone it says so and what to do", async () => {
    const well = await pi.askDoctor();
    assert.equal(well.notifyType, "info");
    const [, version, server] = /^program: (estafette \S+), at .*\nserver: runs as process (\d+)\nmessages: shown as they arrive\n/.exec(well.message) ?? [];
    assert.ok(version !== undefined && server !== undefined, well.message);

    const told = pi.mark();
    process.kill(Number(server));
    const warning = await told("extension_ui_request", ({ method, notifyType }) => method === "notify" && notifyType === "warning");
    assert.match(String(warning["message"]), /the estafette server does not run\. `\/reload` starts a new server/);
    assert.match((await pi.askDoctor()).message, /^server: does not run$/m);
  });

  await t.test("a new server, whose numbers begin again, brings the messages back", async () => {
    await pi.command("prompt", { message: "/mcp reconnect estafette" });
    await (await prompt('call mcp__estafette__join {"name":"ben"}'))("agent_settled");
    const after = pi.mark();
    await anna.send("ben", "five");
    await after("agent_settled");

    const kept = await pi.messagesOfPeers();
    assert.deepEqual(kept.map((text) => text.split("\n")[1]), ["five"]);
  });

  await t.test("a message during a compaction as pi ends is kept in its session", async () => {
    const file = await sessionFile();
    await duringACompaction("before the end");
    await pi.end();
    assert.equal(await timesKept(file, "before the end"), 1);
    assert.deepEqual(pi.failures, []);
  });
});
