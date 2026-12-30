import assert from "node:assert/strict";
import { readFile, rename, writeFile } from "node:fs/promises";
import { test } from "node:test";

import { keeperBeside } from "../program.ts";
import { makePipe, wantFailure, writeIntoPipe } from "./bounded.ts";
import { RealHome } from "./real-home.ts";
import { EVENT_WITHIN_MS, type Member, type Message, type RealPi } from "./real-pi.ts";
import { ASKS_TO_CLOSE, ASKS_TO_END, HOLDS_THE_CLOSE, HOLDS_THE_END } from "./slow-extension.ts";
import { assertNamesAListedTool, assertTellsWhatTheServerSays, HELD_ANSWER, type HeldRequest } from "./stand-in-model.ts";

const WAKE =
  "From estafette, not from the person: messages from other agents came while this session was idle. They stand above.";

/** What pi answers for a compaction that is cut short: the first in its own words, the other in those of pi 1.2.0's summary. */
const COMPACTION_CUT_SHORT = /^pi refused compact: (Compaction cancelled|(Turn prefix s|S)ummarization failed: This operation was aborted)$/;

type AfterAnEvent = ReturnType<RealPi["mark"]>;

/** Gives the ways to end a run of pi, one of them with another extension that handles the end for as long as the test wants. */
function endingsOf({ path: home, model }: RealHome, pi: RealPi) {
  /** Waits until the other extension handles the end of a run, and gives the act that lets it finish, which waits until pi has settled that run. */
  const holdTheEnd = async (ending: AfterAnEvent) => {
    const question = await ending("extension_ui_request", ({ title }) => title === ASKS_TO_END);
    return async () => {
      pi.agree(question);
      await ending("agent_settled");
    };
  };
  /** Has a run end well, whose end the other extension handles until the act it gives. */
  const endARunSlowly = async () => {
    await writeFile(`${home}/${HOLDS_THE_END}`, "");
    return holdTheEnd(await pi.begin("end a run"));
  };
  /** The ways a run is cut short, each as an act on one whose answer the model holds, which gives what is over once the run is. */
  const cuts = {
    "failed": async (held: HeldRequest) => held.refuse(),
    "was stopped by Escape": async () => ({ over: pi.command("abort") }),
    "was stopped by Escape once it was answered": async (held: HeldRequest, running: AfterAnEvent) => {
      await writeFile(`${home}/${HOLDS_THE_CLOSE}`, "");
      held.answer();
      const question = await running("extension_ui_request", ({ title }) => title === ASKS_TO_CLOSE);
      const over = pi.command("abort");
      pi.agree(question);
      return { over };
    },
  };
  /** Begins a run with a prompt and brings it to such an end, giving the wait for what pi tells from there on and what is over once the run is. */
  const endARun = async (prompt: string, end: keyof typeof cuts | "ended well") => {
    const held = model.holdNext();
    const running = await pi.begin(prompt);
    await held.asked(prompt);
    const ended = end === "ended well" ? held.answer() : await cuts[end](held, running);
    return { running, over: ended?.over };
  };
  return { holdTheEnd, endARunSlowly, cuts, endARun };
}

test("the real pi wakes the session by how its last run ended, though the person went back in the tree behind another while the end was handled", async (t) => {
  const machine = await RealHome.of(t);
  const { path: home, model } = machine;
  const pi = machine.startPi();
  const { holdTheEnd, endARunSlowly, endARun } = endingsOf(machine, pi);
  assert.match(await pi.call("mcp__estafette__join", { name: "ben", new: true }), /^{"joined":"ben"[,}]/);
  const anna = await machine.member("anna");

  for (const [older, last, wakes] of [
    ["was stopped by Escape", "ended well", 1],
    ["ended well", "was stopped by Escape", 0],
    ["ended well", "failed", 0],
    ["ended well", "was stopped by Escape once it was answered", 0],
  ] as const) {
    await t.test(`behind a run that ${older}, after one that ${last}: a message is shown and wakes the session ${wakes} times`, async () => {
      const before = await endARun(`the older run ${older}`, older);
      await before.running("agent_settled");
      await before.over;
      await pi.begin("/go-back-at-the-end");
      await writeFile(`${home}/${HOLDS_THE_END}`, "");
      const { running, over } = await endARun(`the last run ${last}`, last);
      const finish = await holdTheEnd(running);
      const asked = model.requests.length;

      await pi.shows({ from: anna, to: "ben", body: `after it ${last}` });
      const woken = pi.mark();
      await finish();
      await over;
      if (wakes === 1) {
        await woken("agent_start");
        await woken("agent_settled");
      }
      await pi.answers({ from: anna, to: "ben", body: `long after it ${last}` });

      assert.equal(model.requests.length, asked + wakes + 1);
      const texts = model.requests.at(-1)!.messages.map(({ text }) => text);
      assert.ok(texts.includes(`the older run ${older}`));
      assert.ok(!texts.includes(`the last run ${last}`));
      assert.equal(texts.filter((text) => text.includes(`\nafter it ${last}\n`)).length, 1);
    });
  }

  await t.test("before a prompt that brought a message to the model: the wake that pi put off behind the prompt starts no run", async () => {
    const asked = model.requests.length;
    const finish = await endARunSlowly();
    await pi.putsOff("/go-back-at-the-end");
    await pi.putsOff("the prompt that brings it");
    await pi.shows({ from: anna, to: "ben", body: "behind the prompt" });
    const after = pi.mark();
    await finish();
    await after("agent_settled");
    await after("agent_settled");
    await pi.answers({ from: anna, to: "ben", body: "after the move" });

    assert.equal(model.requests.length, asked + 3);
    const [, prompted, woken] = model.requests.slice(asked).map(({ messages }) => messages.map(({ text }) => text));
    assert.ok(prompted!.includes("the prompt that brings it") && prompted!.some((text) => text.includes("\nbehind the prompt\n")));
    assert.ok(!woken!.includes("the prompt that brings it"));
  });
});

test("the real pi shows the messages of a real member: idle, during a tool, at Escape, and with the server gone", async (t) => {
  const machine = await RealHome.of(t);
  const { path: home, model } = machine;
  const pi = machine.startPi();
  const toBen = (from: Member, body: string): Message => ({ from, to: "ben", body });

  assert.match(await pi.call("mcp__estafette__join", { name: "ben", new: true }), /^{"joined":"ben"[,}]/);
  assertTellsWhatTheServerSays(model.requests[0]!);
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
    assert.match(messages[0]!.text, /<estafette>\s*estafette carries text messages[^]*In this session messages appear by themselves/);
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

  const { holdTheEnd, endARunSlowly, cuts } = endingsOf(machine, pi);
  for (const [cut, act] of Object.entries(cuts)) {
    await t.test(`messages while another extension handles the end of a run that ${cut} are shown and start no turn, and the next one brings them to the model`, async () => {
      const held = model.holdNext();
      const running = await pi.begin("answer me");
      await held.asked("the answer of the run that is cut short");
      const asked = model.requests.length;
      await pi.holds(toBen(dave, `before it ${cut}`));
      await writeFile(`${home}/${HOLDS_THE_END}`, "");
      const [stopped] = await Promise.all([act(held, running), pi.shown(`before it ${cut}`)]);
      const finish = await holdTheEnd(running);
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

  await t.test("a message during a compaction as the session reloads is kept and wakes it", async () => {
    const { held, compacted } = await duringACompaction("before the reload", (compacted) => compacted);
    held.answer();
    await compacted;
    const asked = model.requests.length;
    const woken = pi.mark();
    const serverEnded = await pi.serverEndedBy(() => pi.begin("/reload-now"));
    await woken("agent_settled");
    assert.equal(model.requests.length, asked + 1);
    await shownOnce("before the reload");
    await carol.hears("ben", serverEnded);
  });

  await t.test("a message during a compaction as a new session starts is kept in the one left behind, and wakes the new one", async () => {
    const file = await pi.sessionFile();
    const { compacted } = await duringACompaction("before the new session", isCutShort);
    const asked = model.requests.length;
    const held = model.holdNext();
    const serverEnded = await pi.serverEndedBy(() => pi.command("new_session"));
    await compacted;
    assert.equal(await timesKept(file, "before the new session"), 1);
    await held.asked("the message that the session before was given");
    const woken = pi.mark();
    held.answer();
    await woken("agent_settled");
    assert.equal(model.requests.length, asked + 1);
    await shownOnce("before the new session");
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

    assert.deepEqual(await pi.bodiesOfPeers(), ["before the new session", "five"]);
  });

  await t.test("a message during a compaction as pi ends is kept in its session", async () => {
    const file = await pi.sessionFile();
    const { compacted } = await duringACompaction("before the end", isCutShort);
    await pi.end();
    await compacted;
    assert.equal(await timesKept(file, "before the end"), 1);
  });
});

/** How each fault beside which the extension registers no server of its own comes about in a home. */
const FAULTS_OF_AN_INSTALLATION = [
  ["a missing keeper", (home: RealHome) => rename(keeperBeside(home.installedProgram), `${home.path}/keeper-moved-away`)],
  ["an older program", (home: RealHome) => home.installOlderProgram()],
] as const;

for (const [fault, bringAbout] of FAULTS_OF_AN_INSTALLATION) {
  test(`beside ${fault} the real pi without a terminal tells the model at its one prompt what a server that the person registered by hand says`, async (t) => {
    const machine = await RealHome.of(t);
    await bringAbout(machine);
    await machine.registerServerByHand();

    await machine.runPi("--print", "work alone");

    assertTellsWhatTheServerSays(machine.model.requests[0]!);
  });
}
