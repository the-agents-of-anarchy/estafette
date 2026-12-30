#!/usr/bin/env node
import { accessSync, constants, mkdirSync, writeFileSync } from "node:fs";
import net from "node:net";
import { isAbsolute } from "node:path";
import readline from "node:readline";
import { parseArgs } from "node:util";

if (process.argv[2] === "--version") {
  console.log("estafette 0.2.1");
  process.exit(0);
}

if (process.argv[2] === "help") {
  console.log(process.argv[3] === "mcp" ? "      --keeper <PATH>\n          unless `ESTAFETTE_KEY` hands the key\n      --name <NAME>" : "  mcp    Serve this session");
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

const inbox = net.createServer((client) => {
  client.setEncoding("utf8").once("data", (line) => {
    const { since } = JSON.parse(line);
    for (const frame of frames) if (frame.seq > since) client.write(lineOf(frame));
    clients.add(client);
    tell({ clientSince: since });
    if (isEnding) client.end();
  });
  client.on("close", () => {
    clients.delete(client);
    tell({ clientLeft: true });
  });
  client.on("error", () => clients.delete(client));
});

/** Ends as the program does, which still serves a client that connected before. */
function end() {
  isEnding = true;
  lastFrames.forEach(orders.deliver);
  inbox.close(() => process.exit(0));
  orders.closeClients();
}

const orders = {
  join({ name, card }) {
    const linked = card ?? handed.card;
    const message = linked === undefined ? undefined : refusalOf(linked);
    const answer = message === undefined ? { joined: name } : { code: "card_refused", message };
    tell({ answered: { answer: JSON.stringify(answer), isError: message !== undefined } });
  },
  deliver(message) {
    const frame = { seq: frames.length + 1, ...message };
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
  stopListening() {
    inbox.close(() => {
      writeFileSync(socket, "");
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
