import assert from "node:assert/strict";
import { copyFile, mkdir, readdir, readFile, writeFile } from "node:fs/promises";
import { test } from "node:test";

import { RealHome } from "./real-home.ts";
import { commandOf, STARTED_WITH_THE_KEEPER } from "./real-pi.ts";
import { assertNamesAListedTool } from "./stand-in-model.ts";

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

  /** Has an act end ben's server, and waits until anna hears the next one of his. */
  const comeBackAfter = async (act: () => Promise<unknown>) => anna.hears("ben", await pi.serverEndedBy(act));

  /** Has an act kill pi and start it anew, and waits until the old server is over and anna hears the next one, which she can before that, since a server that holds its name by the keeper waits out its departure. */
  const comeBackAfterAKill = async (act: () => Promise<unknown>) => {
    let killed = 0;
    await pi.serverEndedBy(async () => {
      killed = Date.now();
      await act();
    });
    await anna.hears("ben", killed);
  };

  /** Wants a message of anna's to reach ben's session at the first try and to bring his agent one turn, and his answer on its way without a join. */
  const wantBenReached = async (body: string) => {
    const asked = model.requests.length;
    await pi.answers({ from: anna, to: "ben", body });
    assert.equal(model.requests.length, asked + 1);
    assert.match(await pi.call("mcp__estafette__send", { to: "anna", message: `ben has ${body}` }), /^{"delivered":true[,}]/);
  };

  await t.test("after /reload", async () => {
    await comeBackAfter(() => pi.begin("/reload-now"));
    await wantBenReached("after the reload");
  });

  await t.test("after pi ended and `pi --continue`", async () => {
    await comeBackAfter(async () => {
      await pi.end();
      await anna.hearsNoMore("ben");
      pi = home.startPi("--continue");
    });
    await wantBenReached("after the end");
  });

  await t.test("not in another session he resumes, and again when he is back", async () => {
    await pi.command("switch_session", { sessionPath: namelessFile });
    await anna.hearsNoMore("ben");
    await comeBackAfter(() => pi.command("switch_session", { sessionPath: file }));
    await wantBenReached("after the resume");
  });

  await t.test("after /new, twice without a word between", async () => {
    await pi.command("new_session");
    await comeBackAfter(() => pi.command("new_session"));
    await wantBenReached("after the new session");
    assert.notEqual(await pi.sessionFile(), file);
  });

  await t.test("after /fork and /clone", async () => {
    await pi.command("switch_session", { sessionPath: file });
    const { messages } = await pi.command<{ messages: { entryId: string }[] }>("get_fork_messages");
    await comeBackAfter(async () => pi.command("fork", { entryId: messages.at(-1)!.entryId }));
    await wantBenReached("after the fork");
    await comeBackAfter(() => pi.command("clone"));
    await wantBenReached("after the clone");
  });

  await t.test("beside a session forked from his by `pi --fork`, which has no name", async () => {
    const beside = home.startPi("--fork", await pi.sessionFile());
    assert.match(await beside.call("mcp__estafette__peers", {}), /not_joined.*Join first, with the name you were given\./);
    await wantBenReached("beside the fork");
    await beside.end();
  });

  await t.test("after a kill of pi and a start at once", async () => {
    await comeBackAfterAKill(async () => {
      await pi.kill();
      pi = home.startPi("--continue");
    });
    await wantBenReached("after the kill");
  });

  await t.test("and `inbox` gives him again what came since that start, and nothing from before it", async () => {
    const { messages } = JSON.parse(await pi.call("mcp__estafette__inbox", { last: 20 })) as { messages: { message: string }[] };
    assert.deepEqual(messages.map(({ message }) => message), ["after the kill"]);
  });

  await t.test("and his name is in pi's file of his session, by an entry whose session id is in no request to the model", async () => {
    const entry = /"type":"custom","customType":"estafette-name","data":\{"name":"ben",[^}]*"session":"([^"]+)"/;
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

  await t.test("but a server that he registered himself is started as he wrote it, without the name and the card that are kept, and a message there names a tool the model has", async () => {
    assert.match(await commandOf(await pi.server()), new RegExp(`${STARTED_WITH_THE_KEEPER} --name ben$`));
    const session = await pi.sessionFile();
    const serverEnded = await pi.serverEndedBy(() => pi.end());
    const kept = await readFile(session, "utf8");
    const keptWithACard = kept.replaceAll('"data":{"name":"ben",', '"data":{"name":"ben","card":"/cards/ben.card.md",');
    assert.notEqual(keptWithACard, kept);
    await writeFile(session, keptWithACard);
    await home.registerServerByHand();
    pi = home.startPi("--continue");
    await pi.prompt("answer me");
    assert.ok((await commandOf(await pi.server())).endsWith(` mcp --keeper ${home.keeper}`));
    await pi.call("mcp__estafette__join", { name: "ben" });
    await anna.hears("ben", serverEnded);
    const asked = model.requests.length;
    await wantBenReached("to his own server");
    assertNamesAListedTool(model.requests[asked]!);
  });
});

test("a second anna, whom the others know as anna-2 and who also joined by that name, comes back after /reload with her own card", async (t) => {
  const home = await RealHome.of(t);
  const first = await home.member("anna");
  const cards = `${home.path}/cards-of-the-second`;
  await mkdir(`${cards}/local`, { recursive: true, mode: 0o700 });
  await copyFile(`${home.path}/.local/share/estafette/cards/local/anna.yaml`, `${cards}/local/first-anna.yaml`);
  const pi = home.withVariables({ ESTAFETTE_CARDS_DIR: cards }).startPi();
  assert.match(await pi.call("mcp__estafette__join", { name: "anna", new: true }), /^{"joined":"anna-2","note":"another anna is here/);
  assert.match(await pi.call("mcp__estafette__join", { name: "anna-2" }), /^{"joined":"anna-2","note":"another anna is here/);
  await first.hears("anna-2");
  const asked = home.model.requests.length;

  await first.hears("anna-2", await pi.serverEndedBy(() => pi.begin("/reload-now")));

  await pi.answers({ from: first, to: "anna-2", body: "welcome back" });
  assert.equal(home.model.requests.length, asked + 1);
  assert.match(await commandOf(await pi.server()), new RegExp(`${STARTED_WITH_THE_KEEPER} --name anna$`));
  assert.deepEqual((await readdir(`${cards}/local`)).sort(), ["anna.key", "anna.yaml", "first-anna.yaml"]);
});
