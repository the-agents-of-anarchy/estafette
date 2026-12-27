import assert from "node:assert/strict";
import { execFile, execFileSync } from "node:child_process";
import { copyFile, mkdir, readdir, readFile, writeFile } from "node:fs/promises";
import { test } from "node:test";

import { until } from "./bounded.ts";
import { RealHome } from "./real-home.ts";
import type { RealPi } from "./real-pi.ts";
import { assertNamesAListedTool } from "./stand-in-model.ts";

const HAPPENS_WITHIN_MS = 30_000;

/** Waits for the server that `/estafette` names, and gives its process id. */
function serverOf(pi: RealPi): Promise<number> {
  return until(HAPPENS_WITHIN_MS, "/estafette names the server", async () => (await pi.askDoctor()).server);
}

/** Waits until a process that is no child of this one has ended. */
function endOf(pid: number): Promise<true> {
  const look = () =>
    new Promise<true | undefined>((resolve) => {
      const bound = { timeout: HAPPENS_WITHIN_MS };
      execFile("/bin/ps", ["-p", String(pid)], bound, (failure) => resolve(failure === null || failure.killed ? undefined : true));
    });
  return until(HAPPENS_WITHIN_MS, `process ${pid} has ended`, look);
}

/** The command line of a process. */
function commandOf(pid: number): string {
  return execFileSync("/bin/ps", ["-o", "args=", "-p", String(pid)], { encoding: "utf8", timeout: HAPPENS_WITHIN_MS }).trim();
}

test("ben is known to the others under his name however pi starts his session again, with no act of his agent", async (t) => {
  const home = await RealHome.of(t);
  const { model } = home;
  const nameless = home.startPi();
  await nameless.prompt("work alone");
  const namelessFile = await nameless.sessionFile();
  await nameless.end();
  let pi = home.startPi();
  await pi.call("mcp__estafette__join", { name: "ben", new: true });
  const file = await pi.sessionFile();
  const anna = await home.member("anna");

  /** Wants ben here, a message of anna's in his session, which his agent had no turn before, and his answer on its way without a join. */
  const wantBenBack = async (body: string) => {
    const asked = model.requests.length;
    const after = pi.mark();
    const shown = pi.markShown();
    await until(HAPPENS_WITHIN_MS, "ben is here and has the message", async () => {
      if (!(await anna.here()).includes("ben")) return undefined;
      return anna.send("ben", body).then(() => true, () => undefined);
    });
    await shown(body);
    await after("agent_settled");
    assert.equal(model.requests.length, asked + 1);
    assert.match(await pi.call("mcp__estafette__send", { to: "anna", message: `ben has ${body}` }), /^{"delivered":true[,}]/);
  };
  const wantBenGone = () => until(HAPPENS_WITHIN_MS, "ben is gone", async () => ((await anna.here()).includes("ben") ? undefined : true));

  await t.test("after /reload", async () => {
    await pi.command("prompt", { message: "/reload-now" });
    await wantBenBack("after the reload");
  });

  await t.test("after pi ended and `pi --continue`", async () => {
    await pi.end();
    await wantBenGone();
    pi = home.startPi("--continue");
    await wantBenBack("after the end");
  });

  await t.test("not in another session he resumes, and again when he is back", async () => {
    await pi.command("switch_session", { sessionPath: namelessFile });
    await wantBenGone();
    await pi.command("switch_session", { sessionPath: file });
    await wantBenBack("after the resume");
  });

  await t.test("after /new, twice without a word between", async () => {
    await pi.command("new_session");
    await pi.command("new_session");
    await wantBenBack("after the new session");
    assert.notEqual(await pi.sessionFile(), file);
  });

  await t.test("after /fork and /clone", async () => {
    await pi.command("switch_session", { sessionPath: file });
    const { data } = (await pi.command("get_fork_messages")) as { data: { messages: { entryId: string }[] } };
    await pi.command("fork", { entryId: data.messages.at(-1)!.entryId });
    await wantBenBack("after the fork");
    await pi.command("clone");
    await wantBenBack("after the clone");
  });

  await t.test("beside a session forked from his by `pi --fork`, which has no name", async () => {
    const beside = home.startPi("--fork", await pi.sessionFile());
    assert.match(await beside.call("mcp__estafette__peers", {}), /not_joined.*Join first, with the name you were given\./);
    await wantBenBack("beside the fork");
    await beside.end();
  });

  await t.test("after a kill of pi and a start at once", async () => {
    const server = await serverOf(pi);
    await pi.kill();
    pi = home.startPi("--continue");
    await endOf(server);
    await wantBenBack("after the kill");
  });

  await t.test("and his name is in pi's file of his session, by an entry whose session id is in no request to the model", async () => {
    const entry = /"type":"custom","customType":"estafette-name","data":\{"name":"ben","session":"([^"]+)"/;
    const [, id] = entry.exec(await readFile(file, "utf8")) ?? [];
    assert.ok(id !== undefined);
    assert.ok(!JSON.stringify(model.requests).includes(id));
  });

  await t.test("and after a compaction the model reads in its request which tool gives earlier messages again", async () => {
    const holdsTheMessage = () => model.requests.at(-1)!.messages.some(({ text }) => text.includes("after the kill\nReply"));
    assert.ok(holdsTheMessage());
    await pi.command("compact");
    await pi.prompt("go on");
    assert.ok(!holdsTheMessage());
    const { messages, tools } = model.requests.at(-1)!;
    assert.match(messages.map(({ role, text }) => (role === "user" ? "" : text)).join("\n"), /estafette carries text messages .* read `inbox` whenever you pause\./s);
    assert.match(tools.get("mcp__estafette__inbox") ?? "", /If you lost your memory of them, `last: 20` gives the last twenty again; those from before a restart are gone\./);
  });

  await t.test("but a server that he registered himself is started as he wrote it, without the name and the card that are kept", async () => {
    assert.match(commandOf(await serverOf(pi)), / mcp --name ben$/);
    const session = await pi.sessionFile();
    await pi.end();
    const kept = await readFile(session, "utf8");
    const keptWithACard = kept.replaceAll('"data":{"name":"ben",', '"data":{"name":"ben","card":"/cards/ben.card.md",');
    assert.notEqual(keptWithACard, kept);
    await writeFile(session, keptWithACard);
    const own = { mcpServers: { estafette: { command: home.installedProgram, args: ["mcp"], exposure: "direct" } } };
    await writeFile(`${home.path}/.pi/agent/mcp.json`, JSON.stringify(own));
    pi = home.startPi("--continue");
    await pi.prompt("answer me");
    assert.match(commandOf(await serverOf(pi)), / mcp$/);
    await pi.call("mcp__estafette__join", { name: "ben" });
    const asked = model.requests.length;
    await wantBenBack("to his own server");
    assertNamesAListedTool(model.requests[asked]!);
  });
});

test("a second anna, whom the others know as anna-2 and who also joined by that name, comes back after /reload with her own card", async (t) => {
  const home = await RealHome.of(t);
  const first = await home.member("anna");
  const cards = `${home.path}/cards-of-the-second`;
  await mkdir(`${cards}/local`, { recursive: true, mode: 0o700 });
  await copyFile(`${home.path}/.local/share/estafette/cards/local/anna.yaml`, `${cards}/local/first-anna.yaml`);
  const pi = home.withCardsIn(cards).startPi();
  assert.match(await pi.call("mcp__estafette__join", { name: "anna", new: true }), /^{"joined":"anna-2","note":"another anna is here/);
  assert.match(await pi.call("mcp__estafette__join", { name: "anna-2" }), /^{"joined":"anna-2","note":"another anna is here/);
  await until(HAPPENS_WITHIN_MS, "the first sees the second", async () => (await first.here())[0]);
  const asked = home.model.requests.length;

  const left = await serverOf(pi);
  await pi.command("prompt", { message: "/reload-now" });
  await endOf(left);

  const after = pi.mark();
  const shown = pi.markShown();
  await until(HAPPENS_WITHIN_MS, "the second is here again and has a message", async () => {
    const [name] = await first.here();
    return name === undefined ? undefined : first.send(name, "welcome back").then(() => true, () => undefined);
  });
  await shown("welcome back");
  await after("agent_settled");
  assert.equal(home.model.requests.length, asked + 1);
  assert.match(commandOf(await serverOf(pi)), / mcp --name anna$/);
  assert.deepEqual((await readdir(`${cards}/local`)).sort(), ["anna.key", "anna.yaml", "first-anna.yaml"]);
});
