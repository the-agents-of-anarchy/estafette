import assert from "node:assert/strict";
import { createPrivateKey, createPublicKey } from "node:crypto";
import { access, readdir, readFile, rename, writeFile } from "node:fs/promises";
import { basename, join } from "node:path";
import { test } from "node:test";

import { keeperBeside } from "../program.ts";
import { BEFORE_THE_DIGITS } from "./key-text.ts";
import { RealHome } from "./real-home.ts";
import { commandOf, type RealPi } from "./real-pi.ts";

/** What stands before the 32 bytes of a secret key in the PKCS8 form that node reads. */
const BEFORE_THE_KEY_IN_PKCS8 = "302e020100300506032b657004220420";
const PUBLIC_KEY_BYTES = 32;
const CARDS_OF_A_NETWORK = ".local/share/estafette/cards";

/** Makes a network with a host at another home, and gives its invitation. */
async function invitationFromElsewhere(machine: RealHome): Promise<string> {
  const inviting = machine.withVariables({ HOME: `${machine.path}/inviting` });
  await inviting.typeToTheKeeper("network", "create", "handed");
  await inviting.typeToTheKeeper("network", "prepare-host", "handed", "host.invalid");
  return (await inviting.typeToTheKeeper("network", "show-invitation", "handed")).trim();
}

/** Gives the public key that a card holds for a member of this secret key. */
function publicKeyOf(key: string): string {
  assert.ok(key.startsWith(BEFORE_THE_DIGITS), "the key does not say what it is");
  const digits = key.slice(BEFORE_THE_DIGITS.length);
  const secret = createPrivateKey({ key: Buffer.from(BEFORE_THE_KEY_IN_PKCS8 + digits, "hex"), format: "der", type: "pkcs8" });
  return createPublicKey(secret).export({ format: "der", type: "spki" }).subarray(-PUBLIC_KEY_BYTES).toString("hex");
}

/** Ends pi, and wants what it was handed to stand in nothing it told or asked the model, and in no file of its home, the session's among them. */
async function wantWrittenNowhere(home: RealHome, pi: RealPi, handed: string): Promise<void> {
  const session = basename(await pi.sessionFile());
  await pi.end();
  const entries = await readdir(home.path, { recursive: true, withFileTypes: true });
  const files = entries.filter((entry) => entry.isFile()).map((entry) => join(entry.parentPath, entry.name));
  const holding = await Promise.all(files.map(async (file) => ((await readFile(file)).includes(handed) ? [file] : [])));

  assert.ok(files.some((file) => basename(file) === session), "the session's file was not among those read");
  assert.deepEqual(holding.flat(), []);
  assert.ok(!(pi.told + JSON.stringify(home.model.requests)).includes(handed), "pi told it, or asked the model with it");
}

test("the real pi's server joins with the key in pi's environment, which nothing writes down", async (t) => {
  const machine = await RealHome.of(t);
  const anna = await machine.member("anna");
  const key = (await machine.estafette("make-key")).trim();
  await writeFile(`${machine.path}/${CARDS_OF_A_NETWORK}/local/ben.yaml`, `handle: ben\npublic_key: ${publicKeyOf(key)}\n`);
  const pi = machine.withVariables({ ESTAFETTE_KEY: key }).startPi();

  assert.match(await pi.call("mcp__estafette__join", { name: "ben" }), /^{"joined":"ben"[,}]/);
  await anna.hears("ben");
  await pi.answers({ from: anna, to: "ben", body: "one" });
  assert.match((await pi.askDoctor()).message, /^program: estafette \S+, at .*\nserver: runs as process \d+\nmessages: shown as they arrive\n/);

  await wantWrittenNowhere(machine, pi, key.slice(BEFORE_THE_DIGITS.length));
});

test("the real pi's server is of the network of the invitation in pi's environment, which nothing writes down", async (t) => {
  const machine = await RealHome.of(t);
  const invitation = await invitationFromElsewhere(machine);
  const pi = machine.withVariables({ ESTAFETTE_INVITATION: invitation }).startPi();

  assert.match(await pi.call("mcp__estafette__join", { name: "ben", new: true }), /^{"joined":"ben"[,}]/);
  await access(`${machine.path}/${CARDS_OF_A_NETWORK}/handed/ben.yaml`);
  await pi.server();
  assert.match((await pi.askDoctor()).message, /\nserver: runs as process \d+\n/);

  await wantWrittenNowhere(machine, pi, invitation);
});

test("the real pi's server, handed key and network, joins where no keeper stands beside the program", async (t) => {
  const machine = await RealHome.of(t);
  const invitation = await invitationFromElsewhere(machine);
  const key = (await machine.estafette("make-key")).trim();
  await rename(keeperBeside(machine.installedProgram), `${machine.path}/keeper-moved-away`);
  const pi = machine.withVariables({ ESTAFETTE_KEY: key, ESTAFETTE_INVITATION: invitation }).startPi();

  assert.match(await pi.call("mcp__estafette__join", { name: "ben" }), /^{"joined":"ben"[,}]/);
  assert.match(await commandOf(await pi.server()), / mcp$/);
  assert.match((await pi.askDoctor()).message, /^program: estafette \S+, at .*\nserver: runs as process \d+\nmessages: shown as they arrive\nleft out: 0 [^\n]*$/);
});
