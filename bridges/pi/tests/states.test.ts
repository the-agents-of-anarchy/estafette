import assert from "node:assert/strict";
import { test, type TestContext } from "node:test";

import { Happening } from "./bounded.ts";
import { Scene, type StandInServer } from "./scene.ts";
import { EVENT_WITHIN_MS, type StandInPi, textOf } from "./stand-in-pi.ts";

const MANY_LOOKS = 5;
const WAKE =
  "From estafette, not from the person: messages from other agents came while this session was idle. They stand above.";
const FROM_ANNA = `Message from peer anna (verified member of your network), sent 2026-12-27T12:03:04.000Z.
The build is green.
Reply with the \`mcp__estafette__send\` tool.`;

const NO_ANSWER_BEGAN = /^messages: shown as they arrive\. No answer began to the last: send any prompt and the model reads it\.$/m;

/** The ways a run can be cut short. */
const CUTS = {
  "failed": (pi) => pi.failAnswer(),
  "was stopped by Escape": (pi) => pi.escape(),
  "was stopped by Escape in a tool": (pi) => pi.escapeTool(),
  "was stopped by Escape once it was answered": (pi) => pi.escapeAnswered(),
} as const satisfies Record<string, (pi: StandInPi) => Promise<void>>;

/** The ways a run can end. */
const ENDS = { ...CUTS, "ended well": (pi: StandInPi) => pi.finishAnswer() };

interface Meeting {
  readonly scene: Scene;
  readonly server: StandInServer;
}

/** Starts a session with its server, behind other extensions where a test has some asked before ours. */
async function meeting(t: TestContext, askedBefore: (scene: Scene) => void = () => {}): Promise<Meeting> {
  const scene = await Scene.of(t);
  askedBefore(scene);
  return { scene, server: await scene.connected() };
}

/** Has messages of anna's arrive, and waits until the extension has them. */
async function arrive({ scene, server }: Meeting, ...bodies: string[]): Promise<void> {
  for (const body of bodies) server.deliver("anna", body);
  await scene.taken(server);
}

/** Wants these messages once each, in their order and on the branch the session goes on with, after this many requests, with nothing left to come. */
async function wantShown({ scene }: Meeting, bodies: string[], requests: number, refusals: string[] = []): Promise<void> {
  await scene.lookTimes(MANY_LOOKS);
  assert.deepEqual(scene.bodies(), bodies);
  for (const message of scene.pi.shown) assert.equal(scene.pi.timesInFile(textOf(message)), 1);
  assert.equal(scene.pi.requests.length, requests);
  assert.deepEqual(scene.pi.refusals, refusals);
}

/** Has another extension take its time over such an event of pi: the next one, or the nth from now. */
function slowly(scene: Scene, event: string, nth = 1): { reached: Promise<void>; finish: () => void } {
  const reached = new Happening();
  const finished = new Happening();
  let asked = 0;
  scene.pi.api.on(event as "agent_settled", () => {
    asked += 1;
    if (asked < nth) return undefined;
    reached.happen();
    return finished.within(EVENT_WITHIN_MS, `the test lets the extension finish ${event}`);
  });
  return {
    get reached() {
      return reached.within(EVENT_WITHIN_MS, `an extension is asked for ${event}`);
    },
    finish: finished.happen,
  };
}

/** Starts a session with its server and with an extension, asked before or after this one, that takes its time over the end of the nth run. */
async function meetingWithASlowEnd(t: TestContext, order: "before" | "after", nth = 1): Promise<{ m: Meeting; ending: ReturnType<typeof slowly> }> {
  let before: ReturnType<typeof slowly> | undefined;
  const m = await meeting(t, (scene) => {
    if (order === "before") before = slowly(scene, "agent_settled", nth);
  });
  return { m, ending: before ?? slowly(m.scene, "agent_settled", nth) };
}

/** Has a run end, with a message meanwhile where there is one, and then another, whose end is still handled as the person goes back in the tree to before its prompt. */
async function backInTheTree(t: TestContext, order: "before" | "after", older: keyof typeof ENDS, last: keyof typeof ENDS, ...meanwhile: string[]) {
  const { m, ending } = await meetingWithASlowEnd(t, order, 2);
  await m.scene.pi.prompt("build it");
  await arrive(m, ...meanwhile);
  await ENDS[older](m.scene.pi);
  await m.scene.pi.prompt("and test it");
  const ended = ENDS[last](m.scene.pi);
  await ending.reached;
  m.scene.pi.goBackBeforeTheLastPrompt();
  return { m, last: { ended, finish: ending.finish } };
}

const requested = ({ scene }: Meeting, count: number) => scene.pi.until(`request ${count}`, () => scene.pi.requests.length === count);

test("idle: a message is shown and wakes the session, as another agent's by the words of spec 3.12", async (t) => {
  const m = await meeting(t);

  m.server.deliver("anna", "The build is green.");
  await requested(m, 1);
  assert.deepEqual(m.scene.pi.requests, [[FROM_ANNA, WAKE]]);
  await m.scene.pi.finishAnswer();

  await wantShown(m, ["The build is green."], 1);
});

test("a prompt on its way, prepared by another extension: the message is shown, and pi refuses the prompt beside the run it woke", async (t) => {
  const m = await meeting(t);
  const input = slowly(m.scene, "input");
  const prompted = m.scene.pi.prompt("build it");
  await input.reached;

  await arrive(m, "one");
  input.finish();
  await prompted;
  await m.scene.pi.finishAnswer();

  await wantShown(m, ["one"], 1, ["pi takes no prompt that it prepared while another run began"]);
});

test("a run being prepared by an extension asked before this one: the message is in its first request", async (t) => {
  let preparing: ReturnType<typeof slowly> | undefined;
  const m = await meeting(t, (scene) => (preparing = slowly(scene, "before_agent_start")));
  const prompted = m.scene.pi.prompt("build it");
  await preparing!.reached;

  await arrive(m, "one");
  assert.deepEqual(m.scene.bodies(), []);
  preparing!.finish();
  await prompted;
  assert.equal(m.scene.pi.requests[0]!.length, 2);
  await m.scene.pi.finishAnswer();

  await wantShown(m, ["one"], 1);
});

test("a run being prepared by an extension asked after this one: the message is in the request after the first", async (t) => {
  const m = await meeting(t);
  const preparing = slowly(m.scene, "before_agent_start");
  const prompted = m.scene.pi.prompt("build it");
  await preparing.reached;

  await arrive(m, "one");
  preparing.finish();
  await prompted;
  await m.scene.pi.finishAnswer();
  await m.scene.pi.finishAnswer();

  await wantShown(m, ["one"], 2);
});

test("a run a message was to start and that fails before its first request: the message is shown, without another try", async (t) => {
  const m = await meeting(t);
  m.scene.pi.failsTheNextRun = true;

  await arrive(m, "one");

  await wantShown(m, ["one"], 0);
});

test("the model answering for the last time: the messages are shown behind the answer, and the run goes on for one request without a wake", async (t) => {
  const m = await meeting(t);
  await m.scene.pi.prompt("build it");

  await arrive(m, "one", "two");
  assert.deepEqual(m.scene.bodies(), []);
  await m.scene.pi.finishAnswer();
  assert.equal(m.scene.pi.requests[1]!.length, 3);
  assert.ok(!m.scene.pi.requests[1]!.includes(WAKE));
  await m.scene.pi.finishAnswer();

  await wantShown(m, ["one", "two"], 2);
});

test("a tool running: the messages wait for it and reach the model together in its next request", async (t) => {
  const m = await meeting(t);
  await m.scene.pi.prompt("build it");

  await arrive(m, "one", "two");
  assert.deepEqual(m.scene.bodies(), []);
  await m.scene.pi.finishTools();
  assert.equal(m.scene.pi.requests[1]!.length, 3);
  await m.scene.pi.type("estafette");
  assert.match(m.scene.pi.notices[0]!.text, /^messages: shown as they arrive$/m);
  await m.scene.pi.finishAnswer();

  await wantShown(m, ["one", "two"], 2);
});

test("a turn's end handled by an extension asked before this one: the message is in the next request", async (t) => {
  let ending: ReturnType<typeof slowly> | undefined;
  const m = await meeting(t, (scene) => (ending = slowly(scene, "turn_end")));
  await m.scene.pi.prompt("build it");
  const finished = m.scene.pi.finishTools();
  await ending!.reached;

  await arrive(m, "one");
  ending!.finish();
  await finished;
  assert.equal(m.scene.pi.requests[1]!.length, 2);
  await m.scene.pi.finishAnswer();

  await wantShown(m, ["one"], 2);
});

test("a turn's end handled by an extension asked after this one: the message is in the request after the next", async (t) => {
  const m = await meeting(t);
  const ending = slowly(m.scene, "turn_end");
  await m.scene.pi.prompt("build it");
  const finished = m.scene.pi.finishTools();
  await ending.reached;

  await arrive(m, "one");
  ending.finish();
  await finished;
  await m.scene.pi.finishAnswer();
  await m.scene.pi.finishAnswer();

  await wantShown(m, ["one"], 3);
});

test("a compaction between two turns: the message waits for the next turn's end", async (t) => {
  const m = await meeting(t);
  await m.scene.pi.prompt("build it");
  m.scene.pi.betweenTurns = async () => {
    m.scene.pi.betweenTurns = async () => {};
    await arrive(m, "one");
  };

  await m.scene.pi.finishTools();
  assert.deepEqual(m.scene.bodies(), []);
  await m.scene.pi.finishAnswer();
  await m.scene.pi.finishAnswer();

  await wantShown(m, ["one"], 3);
});

test("the wait before a retry: the message waits for the retry's end", async (t) => {
  const m = await meeting(t);
  await m.scene.pi.prompt("build it");
  m.scene.pi.betweenTurns = async () => {
    m.scene.pi.betweenTurns = async () => {};
    await arrive(m, "one");
  };

  await m.scene.pi.retryAnswer();
  await m.scene.pi.finishAnswer();
  await m.scene.pi.finishAnswer();

  await wantShown(m, ["one"], 3);
});

test("a compaction after the last turn: the message is shown before the run ends, which goes on for it", async (t) => {
  const m = await meeting(t);
  await m.scene.pi.prompt("build it");
  m.scene.pi.betweenTurns = async () => {
    m.scene.pi.betweenTurns = async () => {};
    await arrive(m, "one");
  };

  await m.scene.pi.finishAnswer();
  assert.ok(!m.scene.pi.requests[1]!.includes(WAKE));
  await m.scene.pi.finishAnswer();

  await wantShown(m, ["one"], 2);
});

test("the end of a run still open to more, handled by an extension asked after this one: the message wakes the session", async (t) => {
  const m = await meeting(t);
  const ending = slowly(m.scene, "agent_before_settle");
  await m.scene.pi.prompt("build it");
  const finished = m.scene.pi.finishAnswer();
  await ending.reached;

  await arrive(m, "one");
  assert.deepEqual(m.scene.bodies(), []);
  ending.finish();
  await requested(m, 2);
  await m.scene.pi.finishAnswer();
  await finished;

  await wantShown(m, ["one"], 2);
});

test("a later extension that will not have the run go on: the message wakes the session once the run is over", async (t) => {
  const m = await meeting(t);
  m.scene.pi.api.on("agent_before_settle", () => ({ continue: false }));
  await m.scene.pi.prompt("build it");

  await arrive(m, "one");
  const finished = m.scene.pi.finishAnswer();
  await requested(m, 2);
  await m.scene.pi.finishAnswer();
  await finished;

  await wantShown(m, ["one"], 2);
});

for (const [title, then] of [
  ["an error of the model after which pi tries no more", "gives up"],
  ["Escape in the wait before a retry", "waits to try again"],
  ["Escape on the compaction after an overflow", "compacts to try again"],
] as const) {
  test(`${title}: the messages are shown and start no turn, and the next one brings them to the model, once though it fails again`, async (t) => {
    const m = await meeting(t);
    await m.scene.pi.prompt("build it");
    m.scene.pi.betweenTurns = async () => {
      m.scene.pi.betweenTurns = async () => {};
      await arrive(m, "two");
    };

    await arrive(m, "one");
    await m.scene.pi.failAnswer(then);
    await wantShown(m, ["one", "two"], 1);
    await m.scene.pi.type("estafette");
    assert.match(m.scene.pi.notices[0]!.text, NO_ANSWER_BEGAN);

    await arrive(m, "three");
    await requested(m, 2);
    assert.equal(m.scene.pi.requests[1]!.length, 5);
    assert.equal(m.scene.pi.requests[1]!.at(-1), WAKE);
    await m.scene.pi.failAnswer();
    await wantShown(m, ["one", "two", "three"], 2);
  });
}

test("a run answered after one that failed: the message wakes the session once the run is over", async (t) => {
  const m = await meeting(t);
  m.scene.pi.api.on("agent_before_settle", () => ({ continue: false }));
  await m.scene.pi.prompt("build it");
  await m.scene.pi.failAnswer();
  await m.scene.pi.prompt("try again");

  await arrive(m, "one");
  const finished = m.scene.pi.finishAnswer();
  await requested(m, 3);
  await m.scene.pi.finishAnswer();
  await finished;

  await wantShown(m, ["one"], 3);
});

test("an error of the model that pi retries: the message asks for no request beside the retry and its own", async (t) => {
  const m = await meeting(t);
  await m.scene.pi.prompt("build it");

  await arrive(m, "one");
  await m.scene.pi.retryAnswer();
  assert.deepEqual(m.scene.bodies(), []);
  await m.scene.pi.finishAnswer();
  await m.scene.pi.finishAnswer();

  await wantShown(m, ["one"], 3);
});

for (const order of ["before", "after"] as const) {
  test(`a run's end handled by an extension asked ${order} this one: the messages are shown at once and make one request`, async (t) => {
    const { m, ending } = await meetingWithASlowEnd(t, order);
    await m.scene.pi.prompt("build it");
    const finished = m.scene.pi.finishAnswer();
    await ending.reached;

    await arrive(m, "one", "two");
    assert.deepEqual(m.scene.bodies(), ["one", "two"]);
    await m.scene.lookTimes(MANY_LOOKS);
    ending.finish();
    await requested(m, 2);
    await m.scene.pi.finishAnswer();
    await finished;
    await wantShown(m, ["one", "two"], 2);

    await arrive(m, "three");
    await wantShown(m, ["one", "two", "three"], 3);
  });
}

test("a command a person runs with `!` before pi takes up a wake it put off: its output is no answer", async (t) => {
  const m = await meeting(t);
  const ending = slowly(m.scene, "agent_settled");
  await m.scene.pi.prompt("build it");
  const finished = m.scene.pi.finishAnswer();
  await ending.reached;

  await arrive(m, "one");
  m.scene.pi.runCommandOfPerson("README.md");
  ending.finish();
  await requested(m, 2);
  await m.scene.pi.finishAnswer();
  await finished;

  await wantShown(m, ["one"], 2);
});

/** Has a run end slowly, a prompt typed meanwhile and then a message arrive, which wants the wake that pi puts off behind the prompt. */
async function arriveBehindAPrompt(m: Meeting): Promise<{ finish: () => void; finished: Promise<void> }> {
  const ending = slowly(m.scene, "agent_settled");
  await m.scene.pi.prompt("build it");
  const finished = m.scene.pi.finishAnswer();
  await ending.reached;
  await m.scene.pi.prompt("and test it");
  await arrive(m, "one");
  return { finish: ending.finish, finished };
}

test("a prompt typed while a run's end is handled: the message reaches the model with it, however long pi prepares it", async (t) => {
  const m = await meeting(t);
  const { finish, finished } = await arriveBehindAPrompt(m);
  const preparing = slowly(m.scene, "input");

  finish();
  await preparing.reached;
  await m.scene.lookTimes(MANY_LOOKS);
  assert.equal(m.scene.pi.requests.length, 1);
  preparing.finish();
  await requested(m, 2);
  assert.equal(m.scene.pi.requests[1]!.at(-1), "and test it");
  assert.equal(m.scene.pi.requests[1]!.length, 3);
  await m.scene.pi.finishAnswer();
  await finished;

  await wantShown(m, ["one"], 2);
});

test("a prompt typed while a run's end is handled and stopped by Escape: no turn follows it", async (t) => {
  const m = await meeting(t);
  const { finish, finished } = await arriveBehindAPrompt(m);
  finish();
  await requested(m, 2);

  await m.scene.pi.escape();
  await finished;

  await wantShown(m, ["one"], 2);
});

test("a prompt typed while a run's end is handled and stopped by Escape after a further message: no turn follows it, and the next message wakes the session", async (t) => {
  const m = await meeting(t);
  const { finish, finished } = await arriveBehindAPrompt(m);
  finish();
  await requested(m, 2);

  await arrive(m, "two");
  await m.scene.pi.escape();
  await finished;
  await wantShown(m, ["one", "two"], 2);

  await arrive(m, "three");
  await m.scene.pi.finishAnswer();
  await wantShown(m, ["one", "two", "three"], 3);
});

test("a wake that pi drops behind a prompt it refuses: the message is shown, and /estafette says that no answer began and what to do", async (t) => {
  const m = await meeting(t);
  const { finish, finished } = await arriveBehindAPrompt(m);
  const compacted = await m.scene.pi.compact();
  finish();
  await finished;
  await compacted();
  await wantShown(m, ["one"], 1, ["pi takes no prompt during a compaction"]);

  await m.scene.pi.type("estafette");
  assert.match(m.scene.pi.notices[0]!.text, NO_ANSWER_BEGAN);
  await arrive(m, "two");
  await m.scene.pi.finishAnswer();
  await m.scene.pi.type("estafette");
  assert.match(m.scene.pi.notices[1]!.text, /^messages: shown as they arrive$/m);

  await wantShown(m, ["one", "two"], 2, ["pi takes no prompt during a compaction"]);
});

for (const during of ["the model's answer", "a tool"] as const) {
  test(`Escape during ${during}: the message is shown and starts no turn`, async (t) => {
    const m = await meeting(t);
    await m.scene.pi.prompt("build it");

    await arrive(m, "one");
    await (during === "a tool" ? m.scene.pi.escapeTool() : m.scene.pi.escape());

    await wantShown(m, ["one"], 1);
  });
}

test("the interrupted run not yet over: the message is shown and starts no turn", async (t) => {
  const m = await meeting(t);
  await m.scene.pi.prompt("build it");
  const ending = slowly(m.scene, "turn_end");
  const escaped = m.scene.pi.escape();
  await ending.reached;

  await arrive(m, "one");
  ending.finish();
  await escaped;

  await wantShown(m, ["one"], 1);
});

for (const [cut, end] of Object.entries(CUTS)) {
  for (const order of ["before", "after"] as const) {
    test(`the end of a run that ${cut} handled by an extension asked ${order} this one: what waited and what arrives is shown and starts no turn, and the next message wakes the session`, async (t) => {
      const { m, ending } = await meetingWithASlowEnd(t, order);
      await m.scene.pi.prompt("build it");
      await arrive(m, "one");
      const ended = end(m.scene.pi);
      await ending.reached;

      await m.scene.lookTimes(MANY_LOOKS);
      await arrive(m, "two");
      assert.deepEqual(m.scene.bodies(), ["one", "two"]);
      ending.finish();
      await ended;
      await wantShown(m, ["one", "two"], 1);

      await arrive(m, "three");
      await requested(m, 2);
      await m.scene.pi.finishAnswer();
      await wantShown(m, ["one", "two", "three"], 2);
    });
  }
}

/** The one end that a reload leaves told to nobody: pi keeps no word of the stop, and this extension was not asked yet. */
const WAKES_ONCE_AFTER_A_RELOAD = "was stopped by Escape once it was answered, before";

for (const [cut, end] of Object.entries(CUTS)) for (const order of ["before", "after"] as const) {
  if (`${cut}, ${order}` === WAKES_ONCE_AFTER_A_RELOAD) continue;
  test(`a reload while the end of a run that ${cut} is handled by an extension asked ${order} this one: what waited and what arrives after it starts no turn`, async (t) => {
    const { m, ending } = await meetingWithASlowEnd(t, order);
    await m.scene.pi.prompt("build it");
    await arrive(m, "one");
    const ended = end(m.scene.pi);
    await ending.reached;
    await m.scene.look();
    await arrive(m, "two");
    assert.deepEqual(m.scene.bodies(), ["one", "two"]);
    await m.server.end();

    await m.scene.reload();
    const next = await m.scene.startServer();
    await m.scene.look();
    await next.tells("clientSince");
    await arrive({ scene: m.scene, server: next }, "three");
    ending.finish();
    await ended;

    await wantShown(m, ["one", "two", "three"], 1);
  });
}

for (const order of ["before", "after"] as const) {
  for (const [older, last, wakes] of [
    ["was stopped by Escape", "ended well", 1],
    ["failed", "ended well", 1],
    ["was stopped by Escape once it was answered", "ended well", 1],
    ["ended well", "failed", 0],
    ["ended well", "was stopped by Escape", 0],
    ["ended well", "was stopped by Escape once it was answered", 0],
  ] as const) {
    test(`the person back in the tree behind a run that ${older} while the end of one that ${last} is handled by an extension asked ${order} this one: a message is shown and wakes the session ${wakes} times`, async (t) => {
      const { m, last: { ended, finish } } = await backInTheTree(t, order, older, last);

      await arrive(m, "one");
      finish();
      if (wakes === 1) {
        await requested(m, 3);
        await m.scene.pi.finishAnswer();
      }
      await ended;
      await wantShown(m, ["one"], 2 + wakes);

      await arrive(m, "two");
      await requested(m, 3 + wakes);
      await m.scene.pi.finishAnswer();
      await wantShown(m, ["one", "two"], 3 + wakes);
    });
  }

  test(`the person back in the tree behind a message no answer began to while the end of a run that ended well is handled by an extension asked ${order} this one: nothing new came, nothing wakes the session, and /estafette says that the branch has no answer`, async (t) => {
    const { m, last: { ended, finish } } = await backInTheTree(t, order, "was stopped by Escape", "ended well", "one");

    finish();
    await ended;

    await wantShown(m, ["one"], 2);
    await m.scene.pi.type("estafette");
    assert.match(m.scene.pi.notices[0]!.text, NO_ANSWER_BEGAN);
  });
}

/** The moments around a prompt typed while a run's end is handled at which the person can go back in the tree, and the messages that the branch shows in the end. */
const MOVES = {
  "nowhere": ["one"],
  "before the prompt is typed": ["one"],
  "before its run, once the message is shown": [],
  "during its run, which pi refuses": ["one"],
  "while its end is handled": ["one"],
} as const;

for (const order of ["before", "after"] as const) {
  for (const [move, shown] of Object.entries(MOVES)) {
    test(`a message whose wake waits behind a prompt, and the person back in the tree ${move}, another extension asked ${order} this one: the prompt's run is the last`, async (t) => {
      const { m, ending } = await meetingWithASlowEnd(t, order);
      const { pi } = m.scene;
      const secondEnd = slowly(m.scene, "agent_settled", 2);
      const goBackAt = (moment: string) => {
        if (move === moment) pi.goBackBeforeTheLastPrompt();
      };
      await pi.prompt("build it");
      const ended = pi.finishAnswer();
      await ending.reached;
      goBackAt("before the prompt is typed");
      await pi.prompt("and test it");
      await arrive(m, "one");
      goBackAt("before its run, once the message is shown");
      ending.finish();
      await requested(m, 2);
      if (move === "during its run, which pi refuses") assert.throws(() => pi.goBackBeforeTheLastPrompt(), /^Error: Wait for the current response to finish/);
      const answered = pi.finishAnswer();
      await secondEnd.reached;
      goBackAt("while its end is handled");
      secondEnd.finish();
      await answered;
      await ended;

      await wantShown(m, [...shown], 2);
    });
  }
}

test("Escape before the model is asked with a message: no other turn is started for it", async (t) => {
  const m = await meeting(t);
  const preparing = slowly(m.scene, "before_agent_start");
  m.scene.pi.failsTheNextRun = true;
  m.server.deliver("anna", "one");
  await preparing.reached;

  await m.scene.pi.settle(true);
  preparing.finish();
  const compacted = await m.scene.pi.compact();
  await compacted("failed");

  await wantShown(m, ["one"], 0);
});

for (const ends of ["done", "failed"] as const) {
  test(`a compaction, then ${ends}: the message waits for its end and wakes the session at the next look`, async (t) => {
    const m = await meeting(t);
    const compacted = await m.scene.pi.compact();

    await arrive(m, "one");
    assert.deepEqual(m.scene.bodies(), []);
    await compacted(ends);
    await m.scene.look();
    await requested(m, 1);
    await m.scene.pi.finishAnswer();

    await wantShown(m, ["one"], 1);
  });
}

for (const ends of ["moved", "cancelled"] as const) {
  test(`a move in the tree, then ${ends}: the message stands on the branch the session goes on with and wakes it`, async (t) => {
    const m = await meeting(t);
    for (const prompt of ["build it", "and test it"]) {
      await m.scene.pi.prompt(prompt);
      await m.scene.pi.finishAnswer();
    }
    const move = await m.scene.pi.moveInTree();

    await arrive(m, "one");
    await move(ends);
    await m.scene.look();
    await requested(m, 3);
    assert.equal(m.scene.pi.requests[2]!.length, ends === "moved" ? 3 : 4);
    await m.scene.pi.finishAnswer();

    await wantShown(m, ["one"], 3);
  });
}

for (const reason of ["new", "resume", "fork", "reload", "quit"]) {
  for (const during of ["a compaction", "a move in the tree"] as const) {
    test(`the session's end by ${reason} during ${during}: the message is kept in it, and nothing wakes it`, async (t) => {
      const m = await meeting(t);
      const over = during === "a compaction" ? await m.scene.pi.compact() : await m.scene.pi.moveInTree();
      await arrive(m, "one", "two");

      await (over as (ends: string) => Promise<void>)(during === "a compaction" ? "failed" : "cancelled");
      await m.scene.pi.unload(reason);

      await wantShown(m, ["one", "two"], 0);
    });
  }
}

test("pi's end during a turn: the turn is ended first, which keeps the message though pi 1.2.0 does not wait for it", async (t) => {
  const m = await meeting(t);
  await m.scene.pi.prompt("build it");
  await arrive(m, "one");
  m.scene.onPause = () => {
    if (m.scene.pi.isToldToAbort && m.scene.time === 1_000) void m.scene.pi.escape();
  };

  await m.scene.pi.unload("quit");

  await wantShown(m, ["one"], 1);
});

test("a reload during a turn: the turn goes on, and so does the run for the message", async (t) => {
  const m = await meeting(t);
  await m.scene.pi.prompt("build it");
  await arrive(m, "one");
  await m.server.end();

  await m.scene.reload();
  assert.equal(m.scene.pi.isToldToAbort, false);
  await m.scene.pi.finishAnswer();
  assert.equal(m.scene.pi.requests.length, 2);
  await m.scene.pi.finishAnswer();

  await wantShown(m, ["one"], 2);
});

test("a reload while a run's end is handled: the wake outlives it", async (t) => {
  const m = await meeting(t);
  const ending = slowly(m.scene, "agent_settled");
  await m.scene.pi.prompt("build it");
  const finished = m.scene.pi.finishAnswer();
  await ending.reached;
  await arrive(m, "one");
  await m.server.end();

  await m.scene.reload();
  ending.finish();
  await requested(m, 2);
  await m.scene.pi.finishAnswer();
  await finished;

  await wantShown(m, ["one"], 2);
});

for (const reason of ["new", "resume", "fork"] as const) {
  for (const bodies of [["one"], []]) {
    test(`the session's end by ${reason} while a run's end is handled, ${bodies.length === 0 ? "without a message" : "with a message"}: nothing wakes it, and pi prints no error`, async (t) => {
      let ending: ReturnType<typeof slowly> | undefined;
      const m = await meeting(t, (scene) => (ending = slowly(scene, "agent_settled")));
      await m.scene.pi.prompt("build it");
      const finished = m.scene.pi.finishAnswer();
      await ending!.reached;
      await arrive(m, ...bodies);
      await m.server.end();
      const left = m.scene.pi;

      await m.scene.replaceSession(reason);
      ending!.finish();
      await finished;

      assert.deepEqual(left.failures, []);
      assert.equal(left.requests.length, 1);
      assert.equal(left.shown.length, bodies.length);
    });
  }
}

test("another extension that rewrites inputs: nothing of this extension's own is among them", async (t) => {
  const inputs: string[] = [];
  const m = await meeting(t, (scene) =>
    scene.pi.api.on("input", ({ text }) => {
      inputs.push(text);
      return { action: "transform", text: `[03:00] ${text}` };
    }),
  );
  const { finish, finished } = await arriveBehindAPrompt(m);
  await m.scene.lookTimes(MANY_LOOKS);
  finish();
  await requested(m, 2);
  await m.scene.pi.finishAnswer();
  await finished;

  assert.deepEqual(inputs, ["build it", "and test it"]);
  await wantShown(m, ["one"], 2);
});
