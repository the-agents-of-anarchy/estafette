import assert from "node:assert/strict";
import { readFile, writeFile } from "node:fs/promises";
import { test } from "node:test";

import { makePipe, wantFailure, writeIntoPipe } from "./bounded.ts";
import { RealHome } from "./real-home.ts";
import { EVENT_WITHIN_MS, type Member, type Message, type RealPi } from "./real-pi.ts";
import { ASKS_TO_CLOSE, ASKS_TO_END } from "./slow-extension.ts";
import { assertNamesAListedTool, HELD_ANSWER, type HeldRequest } from "./stand-in-model.ts";

const WAKE =
  "From estafette, not from the person: messages from other agents came while this session was idle. They stand above.";

/** What pi answers for a compaction that is cut short: the first in its own words, the other in those of pi 1.2.0's summary. */
const COMPACTION_CUT_SHORT = /^pi refused compact: (Compaction cancelled|(Turn prefix s|S)ummarization failed: This operation was aborted)$/;

test("the real pi shows the messages of a real member: idle, during a tool, at Escape, and with the server gone", async (t) => {
  const machine = await RealHome.of(t);
  const { path: home, model } = machine;
  const pi = machine.startPi();
  const toBen = (from: Member, body: string): Message => ({ from, to: "ben", body });

  assert.match(await pi.call("mcp__estafette__join", { name: "ben", new: true }), /^{"joined":"ben"[,}]/);
  const system = model.requests[0]!.messages.filter(({ role }) => role !== "user").map(({ text }) => text).join("\n");
  assert.match(system, /<estafette>\s*estafette carries text messages[^]*In this session messages appear by themselves/);
  const anna = await machine.member("anna");
  const carol = await machine.member("carol");
  const dave = await machine.member("dave");

  await t.test("one install brings the doctor and the skill, and no other command", async () => {
    const { commands } = await pi.command<{ commands: { name: string; source: string; sourceInfo: { origin: string } }[] }>("get_commands");
    const installed = commands.filter(({ sourceInfo }) => sourceInfo.origin === "package");
    assert.deepEqual(installed.map(({ name, source }) => [source, name]), [["extension", "estafette"], ["skill", "skill:transport"]]);
  });

  await t.test("a message wakes the idle session, with its system prompt", async () => {
    const asked = model.requests.length;
    await pi.answers(toBen(anna, "one"));

    const { messages } = model.requests[asked]!;
    assert.equal(messages.at(-1)!.text, WAKE);
    assert.match(messages.at(-2)!.text, /^Message from peer anna \(verified member of your network\), sent .*Z\.\none\nReply with the `mcp__estafette__send` tool\.$/);
    assertNamesAListedTool(model.requests[asked]!);
    assert.match(messages[0]!.role, /system|developer/);
  });

  const startTool = async (name: string) => {
    await makePipe(EVENT_WITHIN_MS, `${home}/${name}`);
    const after = await pi.begin(`call bash {"command":"cat ${home}/${name}"}`);
    await after("tool_execution_start");
    return after;
  };

  await t.test("a message during a running tool is in the next request, after the tool's result", async () => {
    const after = await startTool("tool");
    const asked = model.requests.length;
    await pi.holds(toBen(anna, "two"));
    assert.equal((await pi.bodiesOfPeers()).length, 1);
    await writeIntoPipe(EVENT_WITHIN_MS, "the tool reads its pipe", `${home}/tool`, "tool over");
    await after("agent_settled");

    assert.equal(model.requests.length, asked + 1);
    const [result, message] = model.requests[asked]!.messages.slice(-2);
    assert.deepEqual([result!.role, result!.text], ["tool", "tool over"]);
    assert.match(message!.text, /\ntwo\n/);
  });

  await t.test("a message waiting at Escape is kept without a turn, and the next prompt brings it once", async () => {
    const after = await startTool("escaped");
    const asked = model.requests.length;
    await pi.holds(toBen(anna, "three"));
    await pi.command("clear_queue");
    await pi.command("abort");
    await after("agent_settled");

    assert.equal((await pi.bodiesOfPeers()).at(-1), "three");
    assert.equal(model.requests.length, asked);
    await pi.prompt("go on");
    const brought = model.requests[asked]!.messages.filter(({ text }) => /\nthree\n/.test(text));
    assert.equal(brought.length, 1);
  });

  await t.test("a message waiting when Escape cuts the model's answer is kept without a turn", async () => {
    const after = await pi.begin(HELD_ANSWER);
    await after("message_update");
    const asked = model.requests.length;
    await pi.holds(toBen(anna, "four"));
    await pi.command("clear_queue");
    await pi.command("abort");
    await after("agent_settled");

    assert.equal((await pi.bodiesOfPeers()).at(-1), "four");
    assert.equal(model.requests.length, asked);
  });

  const shownNever = async (body: string) => assert.ok(!(await pi.bodiesOfPeers()).includes(body), body);
  const shownOnce = async (body: string) =>
    assert.equal((await pi.bodiesOfPeers()).filter((shown) => shown === body).length, 1, body);

  await t.test("a message during an answer that ends in an error starts no turn, and the next one brings it to the model", async () => {
    const held = model.holdNext();
    const after = await pi.begin("answer me");
    await held.asked("the answer that is to fail");
    const asked = model.requests.length;
    await pi.holds(toBen(anna, "during the error"));
    held.refuse();
    await after("agent_settled");
    await pi.answers(toBen(anna, "after the error"));

    assert.equal(model.requests.length, asked + 1);
    assert.match(model.requests[asked]!.messages.at(-3)!.text, /\nduring the error\n/);
    assert.match(model.requests[asked]!.messages.at(-2)!.text, /\nafter the error\n/);
    await shownOnce("during the error");
  });

  /** Waits until another extension handles the end of a run, and gives the act that lets it finish, which waits until pi has settled that run. */
  const holdTheEnd = async (ending: ReturnType<RealPi["mark"]>) => {
    const question = await ending("extension_ui_request", ({ title }) => title === ASKS_TO_END);
    return async () => {
      pi.agree(question);
      await ending("agent_settled");
    };
  };
  const endARunSlowly = async () => {
    await writeFile(`${home}/run-end`, "");
    return holdTheEnd(await pi.begin("end a run"));
  };

  /** The ways a run is cut short, each as an act on one whose answer the model holds, which gives what is over once the run is. */
  const cuts = {
    "failed": async (held: HeldRequest) => held.refuse(),
    "was stopped by Escape": async () => ({ over: pi.command("abort") }),
    "was stopped by Escape once it was answered": async (held: HeldRequest, running: ReturnType<RealPi["mark"]>) => {
      await writeFile(`${home}/run-close`, "");
      held.answer();
      const question = await running("extension_ui_request", ({ title }) => title === ASKS_TO_CLOSE);
      const over = pi.command("abort");
      pi.agree(question);
      return { over };
    },
  };
  for (const [cut, act] of Object.entries(cuts)) {
    await t.test(`messages while another extension handles the end of a run that ${cut} are shown and start no turn, and the next one brings them to the model`, async () => {
      const held = model.holdNext();
      const running = await pi.begin("answer me");
      await held.asked("the answer of the run that is cut short");
      const asked = model.requests.length;
      await pi.holds(toBen(dave, `before it ${cut}`));
      await writeFile(`${home}/run-end`, "");
      const shown = pi.shown(`before it ${cut}`);
      const stopped = await act(held, running);
      const finish = await holdTheEnd(running);
      await shown;
      await pi.shows(toBen(dave, `after it ${cut}`));
      await finish();
      await stopped?.over;
      await pi.answers(toBen(dave, `long after it ${cut}`));

      assert.equal(model.requests.length, asked + 1);
      const brought = model.requests[asked]!.messages.filter(({ text }) => text.startsWith("Message from peer dave ")).slice(-3);
      assert.deepEqual(brought.map(({ text }) => text.split("\n")[1]), [`before it ${cut}`, `after it ${cut}`, `long after it ${cut}`]);
    });
  }

  await t.test("messages while another extension handles a run's end are shown once and wake the session, as do later ones", async () => {
    const finish = await endARunSlowly();
    const asked = model.requests.length;
    await pi.shows(toBen(anna, "as the run ended"));
    await pi.shows(toBen(anna, "right behind it"));
    const woken = pi.mark();
    await finish();
    await woken("agent_start");
    await woken("agent_settled");
    assert.match(model.requests[asked]!.messages.at(-3)!.text, /\nas the run ended\n/);
    assert.match(model.requests[asked]!.messages.at(-2)!.text, /\nright behind it\n/);
    assert.equal(model.requests.length, asked + 1);

    await pi.answers(toBen(anna, "after the run's end"));
    assert.match(model.requests.at(-1)!.messages.at(-2)!.text, /\nafter the run's end\n/);
    await shownOnce("after the run's end");
  });

  const isCutShort = (compacted: Promise<unknown>) => wantFailure(COMPACTION_CUT_SHORT, compacted);

  /** Has a member send a message during a compaction, of which the test says how it is to end. */
  const duringACompaction = async (body: string, wantEnd: (compacted: Promise<unknown>) => Promise<unknown>) => {
    const held = model.holdNext();
    const compacted = wantEnd(pi.command("compact"));
    await held.asked("the compaction's summary");
    await pi.holds(toBen(carol, body));
    await shownNever(body);
    return { held, compacted };
  };

  const timesKept = async (file: string, body: string) =>
    (await readFile(file, "utf8")).split("\n").filter((line) => line.includes(`\\n${body}\\n`)).length;

  await t.test("messages whose wake pi drops behind a prompt it refuses are shown once, in their order, and the next prompt brings them", async () => {
    const file = await pi.sessionFile();
    const finish = await endARunSlowly();
    await pi.putsOff("refused by pi");
    await pi.shows(toBen(carol, "first behind it"));
    await pi.shows(toBen(carol, "second behind it"));
    const held = model.holdNext();
    const compacted = pi.command("compact");
    await held.asked("the summary of the compaction behind the run's end");
    await finish();
    held.answer();
    await compacted;
    assert.match((await pi.askDoctor()).message, /\. No answer began to the last: send any prompt and the model reads it\.\n/);
    const asked = model.requests.length;
    await pi.prompt("go on");

    assert.deepEqual([...(await readFile(file, "utf8")).matchAll(/n(first|second) behind it/g)].map(([, order]) => order), ["first", "second"]);
    assert.equal(model.requests.length, asked + 1);
    assert.match(model.requests[asked]!.messages.at(-2)!.text, /\nsecond behind it\n/);
    assert.ok(model.requests.every(({ messages }) => messages.every(({ text }) => text !== "refused by pi")));
  });

  await t.test("a message while pi summarises for a move in the tree stands on the branch the session goes on with and wakes it", async () => {
    const held = model.holdNext();
    const moved = pi.begin("/go-back");
    await held.asked("the summary of the move in the tree");
    const asked = model.requests.length;
    await pi.holds(toBen(carol, "during the move"));
    await shownNever("during the move");
    const woken = pi.mark();
    held.answer();
    await moved;
    await woken("agent_settled");

    await shownOnce("during the move");
    assert.equal(model.requests.length, asked + 1);
    assert.match(model.requests[asked]!.messages.at(-2)!.text, /\nduring the move\n/);
  });

  await t.test("a message during a compaction as the session reloads is kept", async () => {
    const { held, compacted } = await duringACompaction("before the reload", (compacted) => compacted);
    held.answer();
    await compacted;
    const serverEnded = await pi.serverEndedBy(() => pi.begin("/reload-now"));
    await shownOnce("before the reload");
    await carol.hears("ben", serverEnded);
  });

  await t.test("a message during a compaction as a new session starts is kept in the one left behind", async () => {
    const file = await pi.sessionFile();
    const { compacted } = await duringACompaction("before the new session", isCutShort);
    const asked = model.requests.length;
    const serverEnded = await pi.serverEndedBy(() => pi.command("new_session"));
    await compacted;
    assert.equal(model.requests.length, asked);
    assert.equal(await timesKept(file, "before the new session"), 1);
    await carol.hears("ben", serverEnded);
  });

  await t.test("/estafette says that all is well, and once the server is gone it says so and what to do", async () => {
    const server = await pi.server();
    assert.match((await pi.askDoctor()).message, /^program: estafette \S+, at .*\nserver: runs as process \d+\nmessages: shown as they arrive\n/);

    const told = pi.mark();
    process.kill(server);
    const warning = await told("extension_ui_request", ({ method, notifyType }) => method === "notify" && notifyType === "warning");
    assert.match(String(warning["message"]), /the estafette server does not run\. `\/reload` starts a new server/);
    assert.match((await pi.askDoctor()).message, /^server: does not run$/m);
  });

  await t.test("a new server, whose numbers begin again, brings the messages back", async () => {
    const serverEnded = Date.now();
    await pi.begin("/mcp reconnect estafette");
    await anna.hears("ben", serverEnded);
    await pi.answers(toBen(anna, "five"));

    assert.deepEqual(await pi.bodiesOfPeers(), ["five"]);
  });

  await t.test("a message during a compaction as pi ends is kept in its session", async () => {
    const file = await pi.sessionFile();
    const { compacted } = await duringACompaction("before the end", isCutShort);
    await pi.end();
    await compacted;
    assert.equal(await timesKept(file, "before the end"), 1);
  });
});
