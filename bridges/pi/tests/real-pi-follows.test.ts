import assert from "node:assert/strict";
import { mkdir, writeFile } from "node:fs/promises";
import { test } from "node:test";

import { until } from "./bounded.ts";
import { PROGRAMS, RealHome } from "./real-home.ts";
import { commandOf, EVENT_WITHIN_MS, STARTED_WITH_THE_KEEPER } from "./real-pi.ts";
import { putScript } from "./scene.ts";
import type { ModelRequest } from "./stand-in-model.ts";

const JOIN = "mcp__estafette__join";
const NO_MESSAGE_CAN_COME = "No message from other agents can come: ";
/** Longer than a server asks for a name in use, and a fault lasts before it is told. */
const NAME_GIVEN_UP_WITHIN_MS = 60_000;

/** Tells whether a request holds a message of another agent with this body. */
function holds({ messages }: ModelRequest, body: string): boolean {
  return messages.some(({ text }) => text.includes(`\n${body}\nReply with `));
}

/** The text of a request that no person and no agent has written. */
function systemPromptOf({ messages }: ModelRequest): string {
  return messages.filter(({ role }) => role === "system" || role === "developer").map(({ text }) => text).join("\n");
}

test("a subagent inside pi is shown no message of the session that started it, which is shown none of the subagent's", async (t) => {
  const home = await RealHome.of(t);
  const { model } = home;
  const pi = home.startPi();
  await pi.call(JOIN, { name: "ben", new: true });
  const anna = await home.member("anna");
  await pi.answers({ from: anna, to: "ben", body: "before the subagent" });
  const task = `call ${JOIN} {"name":"carol","new":true}`;
  const ofTheSubagent = () => model.requests.filter(({ messages }) => messages.some(({ role, text }) => role === "user" && text === task));

  await pi.begin(`/delegate ${task}`);
  await anna.hears("carol");
  await pi.answers({ from: anna, to: "ben", body: "merge the branch" });
  await anna.sendToTheExtension("carol", "how far are you?");
  await until(EVENT_WITHIN_MS, "the subagent's model is asked with the message to it", async () => {
    await pi.begin("/delegate go on");
    return ofTheSubagent().some((request) => holds(request, "how far are you?")) || undefined;
  });

  assert.deepEqual(await pi.bodiesOfPeers(), ["before the subagent", "merge the branch"]);
  for (const body of ["before the subagent", "merge the branch"]) assert.ok(!ofTheSubagent().some((request) => holds(request, body)), `the subagent was shown "${body}"`);
});

test("a join that Escape cuts goes on in the server, and ben comes back under his name after /reload", async (t) => {
  const home = await RealHome.of(t);
  const pi = home.startPi();
  const anna = await home.member("anna");

  const running = await pi.begin(`call ${JOIN} {"name":"ben","new":true}`);
  await running("tool_execution_start");
  await pi.command("abort");
  const { message } = await running("message_end", (event) => (event["message"] as { role: string }).role === "toolResult");
  await running("agent_settled");
  assert.doesNotMatch(JSON.stringify(message), /joined/);
  await anna.hears("ben");

  await anna.hears("ben", await pi.serverEndedBy(() => pi.begin("/reload-now")));

  assert.match(await commandOf(await pi.server()), new RegExp(`${STARTED_WITH_THE_KEEPER} --name ben$`));
});

test("a second window of ben's session, which is refused his name, is told so in the server's words, unasked and by /estafette", async (t) => {
  const home = await RealHome.of(t);
  const first = home.startPi();
  await first.call(JOIN, { name: "ben", new: true });

  const second = home.startPi("--session", await first.sessionFile());
  const told = second.mark();
  await until(NAME_GIVEN_UP_WITHIN_MS, "the window is told that no message can come", () => second.told.includes(NO_MESSAGE_CAN_COME) || undefined);

  const { message } = await second.askDoctor();
  assert.match(message, /^messages: none can come: this session is in no network\. This session was started to join as ben and did not: /m);
  const warning = await told("extension_ui_request", ({ method, message }) => method === "notify" && String(message).startsWith(NO_MESSAGE_CAN_COME));
  assert.match(String(warning["message"]), /^No message from other agents can come: this session is in no network\. This session was started to join as ben and did not: /);
});

test("where `ps` is refused the model is told once the session has joined that no message appears by itself, and never that messages do", async (t) => {
  const home = await RealHome.of(t);
  const refusing = `${home.path}/refusing`;
  await mkdir(refusing);
  await putScript(`${refusing}/ps`, "echo 'ps: Operation not permitted' >&2; exit 126");
  const pi = home.withVariables({ PATH: `${refusing}:${PROGRAMS}`, NODE_OPTIONS: `--require ${import.meta.dirname}/where-ps-tells-of-processes.cjs` }).startPi();
  const lastSystemPrompt = () => systemPromptOf(home.model.requests.at(-1)!);

  await pi.prompt("work alone");
  assert.doesNotMatch(lastSystemPrompt(), /In this session/);

  await pi.call(JOIN, { name: "ben", new: true });
  await pi.prompt("work with the others");
  assert.match(lastSystemPrompt(), /In this session no message appears by itself: read `inbox` whenever you pause, and tell your user that `\/estafette` says what is missing\./);
  assert.doesNotMatch(lastSystemPrompt(), /messages appear by themselves/);
});

test("a session whose own server ends at once is told so though a server that the person registered under another name has joined", async (t) => {
  const home = await RealHome.of(t);
  await home.installProgramWhoseServerEnds();
  await home.registerServerByHand("mine", home.program);
  const pi = home.startPi();
  const told = pi.mark();
  await pi.call("mcp__mine__join", { name: "ben", new: true });

  const warning = await told("extension_ui_request", ({ method, message }) => method === "notify" && String(message).startsWith("No message from other agents"));
  assert.match(String(warning["message"]), /: the estafette server does not run\. /);
  const { message } = await pi.askDoctor();
  assert.match(message, /^server: does not run\nmessages: not shown\. .*\nanother server, which you registered: runs as process \d+; its messages are shown as they arrive$/m);
});

test("a session that never joined is told of by /estafette beside a server of the person's that has, and the model is told neither sentence until it has joined", async (t) => {
  const home = await RealHome.of(t);
  await home.registerServerByHand("mine", home.program);
  const pi = home.startPi();
  await pi.call("mcp__mine__join", { name: "anna", new: true });
  const lastSystemPrompt = () => systemPromptOf(home.model.requests.at(-1)!);
  assert.doesNotMatch(lastSystemPrompt(), /In this session/);

  const { message } = await until(EVENT_WITHIN_MS, "both servers are connected", async () => {
    const answer = await pi.askDoctor();
    return answer.message.includes("another server") && answer.server !== undefined ? answer : undefined;
  });
  assert.match(message, /^messages: none can come: this session is in no network\. .*\nanother server, which you registered: runs as process \d+; its messages are shown as they arrive$/m);

  await pi.call(JOIN, { name: "ben", new: true });
  await pi.prompt("work with the others");
  assert.match(lastSystemPrompt(), /In this session messages appear by themselves, /);
});

test("a join with a card that Escape cuts once pi has started the server anew keeps the card with the name", async (t) => {
  const home = await RealHome.of(t);
  const card = `${home.path}/ben.card.md`;
  await writeFile(card, "# ben\n");
  const anna = await home.member("anna");
  const pi = home.startPi();
  await pi.call(JOIN, { name: "ben", new: true });
  const joined = await pi.serverEndedBy(async () => process.kill(await pi.server()));
  assert.match(await pi.call("mcp__estafette__peers", {}), /not_joined/);
  await until(EVENT_WITHIN_MS, "the extension follows the new server", async () => ((await pi.askDoctor()).message.includes("in no network") ? true : undefined));

  const running = await pi.begin(`call ${JOIN} ${JSON.stringify({ name: "ben", card })}`);
  await running("tool_execution_start");
  await pi.command("abort");
  await running("agent_settled");
  await anna.hears("ben", joined);
  await pi.serverEndedBy(() => pi.begin("/reload-now"));

  assert.match(await commandOf(await pi.server()), new RegExp(`${STARTED_WITH_THE_KEEPER} --name ben --card ${card}$`));
});
