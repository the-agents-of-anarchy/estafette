#!/usr/bin/env node
import { mkdirSync, writeFileSync } from "node:fs";
import net from "node:net";
import readline from "node:readline";

if (process.argv[2] === "--version") {
  console.log("estafette 0.2.1");
  process.exit(0);
}

const directory = `${process.env.XDG_RUNTIME_DIR}/estafette-${process.getuid()}`;
mkdirSync(directory, { recursive: true, mode: 0o700 });
const socket = `${directory}/${process.pid}.sock`;
const frames = [];
const clients = new Set();
const tell = (event) => process.stdout.write(`${JSON.stringify(event)}\n`);
const lineOf = (frame) => `${JSON.stringify(frame)}\n`;

const inbox = net.createServer((client) => {
  readline.createInterface({ input: client }).once("line", (line) => {
    const { since } = JSON.parse(line);
    for (const frame of frames) if (frame.seq > since) client.write(lineOf(frame));
    clients.add(client);
    tell({ clientSince: since });
  });
  client.on("close", () => {
    clients.delete(client);
    tell({ clientLeft: true });
  });
  client.on("error", () => clients.delete(client));
});

const orders = {
  deliver(message) {
    const frame = { seq: frames.length + 1, ...message };
    frames.push(frame);
    for (const client of clients) client.write(lineOf(frame));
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
readline
  .createInterface({ input: process.stdin })
  .on("line", (line) => {
    const { order, value } = JSON.parse(line);
    orders[order](value);
  })
  .on("close", () => process.exit(0));
