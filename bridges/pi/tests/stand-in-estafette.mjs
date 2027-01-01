#!/usr/bin/env node
import { createHash } from "node:crypto";
import { accessSync, appendFileSync, constants, mkdirSync } from "node:fs";
import net from "node:net";
import { isAbsolute } from "node:path";
import readline from "node:readline";
import { parseArgs } from "node:util";
import { leaveDeadSocket } from "./bounded.ts";

if (process.argv[2] === "--version") {
  console.log("estafette 0.2.1");
  process.exit(0);
}

if (process.argv[2] === "help") {
  console.log(process.argv[3] === "mcp" ? "      --keeper <PATH>\n          unless `ESTAFETTE_KEY` hands the key\n      --name <NAME>" : "  mcp    Serve this session");
  process.exit(0);
}

/** Notes that it was asked for a mark, and shows that of the network whose secret the invitation at hand holds before its hosts, refuses it as 0.7.1 does, or never ends. */
if (process.argv[2] === "show-network-mark") {
  appendFileSync(`${process.env.HOME}/marks-asked`, "ESTAFETTE_KEY" in process.env ? "asked with a key\n" : "asked\n");
  if (process.env.STAND_IN_SHOWS_A_MARK === "never") process.exit(2);
  if (process.env.STAND_IN_SHOWS_A_MARK === "late") await new Promise(() => net.createServer().listen(0, "127.0.0.1"));
  const [secret] = (process.env.ESTAFETTE_INVITATION ?? "").trim().split("@");
  console.log(createHash("sha256").update(secret).digest("hex").slice(0, 32));
  process.exit(0);
}

const options = { keeper: { type: "string" }, name: { type: "string" }, card: { type: "string" } };
const { values: handed } = parseArgs({ args: process.argv.slice(3), options });
const directory = `${process.env.XDG_RUNTIME_DIR}/estafette-${process.env.STAND_IN_UID}`;
mkdirSync(directory, { recursive: true, mode: 0o700 });
const socket = `${directory}/${process.pid}.sock`;
const frames = [];
const lastFrames = [];
const clients = new Set();
const NOT_JOINED = { not_joined: "Join first, with the name you were given." };
let isEnding = false;
const tell = (event) => process.stdout.write(`${JSON.stringify(event)}\n`);
const lineOf = (frame) => `${JSON.stringify(frame)}\n`;

/** What the contract has the program say of a card it does not take, or nothing. */
function refusalOf(card) {
  if (!isAbsolute(card) || !card.endsWith("card.md")) return `A card's file is given by its whole path and its name ends in card.md; ${card} is not. Nothing was joined.`;
  try {
    accessSync(card, constants.R_OK);
  } catch ({ code }) {
    return `The card ${card} cannot be read: ${code}. Nothing was joined.`;
  }
}

/** The name of the network this server is handed for a join; one it is handed by an invitation alone has a name only where this machine keeps that network. */
const handedNetwork = process.env.ESTAFETTE_NETWORK || (process.env.ESTAFETTE_INVITATION ? process.env.STAND_IN_NETWORK_OF_THE_INVITATION : (process.env.STAND_IN_ONLY_NETWORK ?? "local"));
const isHandedAGoneNetwork = handedNetwork !== undefined && handedNetwork === process.env.STAND_IN_GONE_NETWORK;
const isJoiningAtItsStart = handed.name !== undefined && !isHandedAGoneNetwork;
/** The network that the line names, which is none until a join was handed one, at the start under a name or at a call of `join`. */
let network = isJoiningAtItsStart ? handedNetwork : undefined;
let membership = isJoiningAtItsStart ? { name: handed.name } : NOT_JOINED;

/** The line that says whose this server is. */
function whoseLine() {
  return lineOf({ mark: process.env.ESTAFETTE_SESSION || undefined, network, ...membership });
}

/** Tells every client that asked whose this server is, which all do, what it is from now on. */
function become(next) {
  membership = next;
  for (const client of clients) client.write(whoseLine());
}

const inbox = net.createServer((client) => {
  client.setEncoding("utf8").once("data", (line) => {
    const { since, whose } = JSON.parse(line);
    if (whose) client.write(whoseLine());
    if (since === undefined) {
      tell({ lookedAt: true });
      return client.end();
    }
    for (const frame of frames) if (frame.seq > since) client.write(lineOf(frame));
    clients.add(client);
    tell({ clientSince: since });
    if (isEnding) client.end();
  });
  client.on("close", () => {
    if (clients.delete(client)) tell({ clientLeft: true });
  });
  client.on("error", () => {});
});

/** Ends as the program does, which still serves a client that connected before. */
function end() {
  isEnding = true;
  lastFrames.forEach(orders.deliver);
  inbox.close(() => process.exit(0));
  orders.closeClients();
}

const orders = {
  join({ name, card, knownAs }) {
    network = handedNetwork;
    const linked = card ?? handed.card;
    const message = linked === undefined ? undefined : refusalOf(linked);
    const answer = message === undefined ? { joined: knownAs ?? name } : { code: "card_refused", message };
    if (message === undefined && name !== membership.known_as) become({ name, known_as: knownAs });
    tell({ answered: { answer: JSON.stringify(answer), isError: message !== undefined } });
  },
  become,
  deliver(message) {
    const frame = { seq: frames.length + 1, to: membership.name ?? membership.joining, ...message };
    frames.push(frame);
    for (const client of clients) client.write(lineOf(frame));
  },
  deliverAsItEnds(message) {
    lastFrames.push(message);
  },
  writeRaw(text) {
    for (const client of clients) client.write(text);
  },
  closeClients() {
    for (const client of clients) client.end();
  },
  stopListening(milliseconds) {
    inbox.close(async () => {
      await leaveDeadSocket(milliseconds, socket);
      tell({ stoppedListening: true });
    });
    for (const client of clients) client.end();
  },
};

inbox.listen(socket, () => tell({ listening: true }));
tell({ handed });
readline
  .createInterface({ input: process.stdin })
  .on("line", (line) => {
    const { order, value } = JSON.parse(line);
    orders[order](value);
  })
  .on("close", () => setImmediate(end));
