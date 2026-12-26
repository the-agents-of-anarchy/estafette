import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import { test } from "node:test";

import { findProgram } from "../program.ts";
import { Member, RealPi } from "./real-pi.ts";
import { HELD_ANSWER, StandInModel } from "./stand-in-model.ts";

const REPOSITORY = resolve(import.meta.dirname, "../../..");

test("the real pi shows the messages of a real member: idle, during a tool, at Escape, and with the server gone", async (t) => {
  const program = findProgram(process.env);
  assert.ok(program !== undefined, "this test runs the installed estafette: install it by `sh install.sh`");
  const home = await mkdtemp("/tmp/estafette-pi-");
  t.after(() => rm(home, { recursive: true }));
  const environment = {
    HOME: home,
    XDG_RUNTIME_DIR: home,
    PATH: [dirname(program), dirname(process.execPath), "/usr/bin", "/bin"].join(":"),
    PI_OFFLINE: "1",
  };
  const model = await StandInModel.started();
  t.after(() => model.end());
  await mkdir(`${home}/.pi/agent`, { recursive: true });
  await writeFile(`${home}/.pi/agent/models.json`, JSON.stringify(model.configuration));
  await writeFile(`${home}/.pi/agent/settings.json`, JSON.stringify({ defaultProvider: "stand-in", defaultModel: "stand-in" }));
  const pi = await RealPi.withPackage(REPOSITORY, environment, home);
  t.after(() => pi.end());
  const prompt = async (message: string) => {
    const after = pi.mark();
    await pi.command("prompt", { message });
    return after;
  };

  await (await prompt('call mcp__estafette__create_card {"card":"ben","handle":"ben"}'))("agent_settled");
  await (await prompt('call mcp__estafette__init {"card":"ben"}'))("agent_settled");
  const system = model.requests[0]!.messages.filter(({ role }) => role !== "user").map(({ text }) => text).join("\n");
  assert.match(system, /<estafette>\s*estafette carries text messages[^]*In this session messages appear by themselves/);
  const anna = await Member.joined("anna", program, environment, home);
  t.after(() => anna.end());

  await t.test("a message wakes the idle session, with its system prompt", async () => {
    const asked = model.requests.length;
    const after = pi.mark();
    await anna.send("ben", "one");
    await after("agent_settled");

    const { messages } = model.requests[asked]!;
    assert.match(messages.at(-1)!.text, /^Message from peer anna \(verified member of your network\), sent .*Z\.\none\nReply with the send tool\.$/);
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
    await (await prompt('call mcp__estafette__init {"card":"ben"}'))("agent_settled");
    const after = pi.mark();
    await anna.send("ben", "five");
    await after("agent_settled");

    const kept = await pi.messagesOfPeers();
    assert.deepEqual(kept.map((text) => text.split("\n")[1]), ["one", "two", "three", "four", "five"]);
  });
});
