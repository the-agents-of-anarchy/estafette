import assert from "node:assert/strict";
import { type ChildProcess, execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { constants } from "node:fs";
import { mkdir, mkdtemp, open, rename, rm, symlink, writeFile } from "node:fs/promises";
import { createServer, type Socket } from "node:net";
import { createInterface } from "node:readline";
import type { TestContext } from "node:test";

import type { SessionStartEvent } from "@earendil-works/pi-coding-agent";

import { estafetteInPi } from "../extension.ts";
import type { Machine } from "../machine.ts";
import { endProcess, failuresOfEndings, readFromPipe, within } from "./bounded.ts";
import { StandInPi, textOf } from "./stand-in-pi.ts";

const STAND_IN_ESTAFETTE = `${import.meta.dirname}/stand-in-estafette.mjs`;
export const EVENT_WITHIN_MS = 10_000;
const MOST_LOOKS = 100;
const SENT_AT = Date.UTC(2026, 11, 27, 12, 3, 4);

/** What a server was handed on its command line. */
type Handed = { readonly name?: string; readonly card?: string };
/** What the tool `join` answered a call. */
export type JoinAnswer = { readonly answer: string; readonly isError: boolean };
type ServerEvent = { handed: Handed } | { listening: true } | { answered: JoinAnswer } | { clientSince: number } | { clientLeft: true } | { stoppedListening: true };

/** One run of the stand-in for `estafette mcp`, started and ended as pi does. */
export class StandInServer {
  readonly #process: ChildProcess;
  readonly #events: ServerEvent[] = [];
  readonly #lines;
  #delivered = 0;

  constructor(command: readonly [string, ...string[]], environment: Machine["environment"]) {
    const [program, ...parameters] = command;
    this.#process = spawn(program, parameters, { env: environment, stdio: ["pipe", "pipe", "inherit"] });
    this.#lines = createInterface({ input: this.#process.stdout! });
    this.#lines.on("line", (line) => this.#events.push(JSON.parse(line)));
  }

  get pid(): number | undefined {
    return this.#process.pid;
  }

  /** Waits for the next event the server tells, and fails naming it. */
  async tells(name: string): Promise<unknown> {
    const signal = AbortSignal.timeout(EVENT_WITHIN_MS);
    for (;;) {
      const index = this.#events.findIndex((event) => name in event);
      if (index >= 0) return Object.values(this.#events.splice(index, 1)[0]!)[0];
      await once(this.#lines, "line", { signal }).catch(() => {
        throw new Error(`the server told no ${name} within ${EVENT_WITHIN_MS} ms`);
      });
    }
  }

  /** Calls the tool `join` of the server and gives its answer. */
  async join(input: object): Promise<JoinAnswer> {
    this.#order("join", input);
    return (await this.tells("answered")) as JoinAnswer;
  }

  /** Hands the server one message for its inbox. */
  deliver(from: string, body: string): void {
    this.#delivered += 1;
    this.#order("deliver", {
      id: `${this.pid}-${this.#delivered}`,
      from,
      body,
      sent_at: SENT_AT,
      received_at: SENT_AT + 1,
    });
  }

  /** Writes text to every client as it stands. */
  writeRaw(text: string): void {
    this.#order("writeRaw", text);
  }

  /** Closes each client's connection and keeps listening. */
  closeClients(): void {
    this.#order("closeClients");
  }

  /** Closes each connection and refuses new ones, the process and the socket's file staying. */
  async stopListening(): Promise<void> {
    this.#order("stopListening");
    await this.tells("stoppedListening");
  }

  /** Ends the server as pi does, by closing its standard input. */
  end(): Promise<void> {
    return endProcess(this.#process, EVENT_WITHIN_MS);
  }

  #order(order: string, value?: unknown): void {
    this.#process.stdin!.write(`${JSON.stringify({ order, value })}\n`);
  }
}

/** A person's machine in a scratch directory, whose clock and whose waits the test moves. */
export class Scene {
  pi = new StandInPi();
  readonly home: string;
  readonly machine: Machine;
  /** What happens on the machine during each pause of the extension. */
  onPause: () => void = () => {};
  #now = 0;
  readonly #patiences: AbortController[] = [];
  readonly #looks = new Set<() => Promise<void>>();
  readonly #underWay = new Set<() => Promise<void>>();
  readonly #left: StandInPi[] = [];
  readonly #endings: (() => unknown)[] = [];

  private constructor(home: string, machine: Partial<Machine>) {
    this.home = home;
    this.machine = {
      piVersion: "1.12.0",
      pid: process.pid,
      uid: process.getuid?.(),
      environment: { HOME: home, PATH: `${home}/bin:${process.env["PATH"]}`, XDG_RUNTIME_DIR: home },
      processTree: process.platform === "linux" ? "/proc" : undefined,
      leftMembers: new Map(),
      now: () => this.#now,
      pause: async (milliseconds) => {
        this.pass(milliseconds);
        this.onPause();
      },
      every: (_, act) => {
        this.#looks.add(act);
        return () => {
          this.#looks.delete(act);
        };
      },
      giveUpAfter: () => {
        const patience = new AbortController();
        this.#patiences.push(patience);
        return patience.signal;
      },
      ...machine,
    };
  }

  /** Sets up a machine, with the stand-in for estafette where the installer puts the program unless told otherwise, and with a tree of processes of its own where that is wanted. */
  static async of(
    test: TestContext,
    {
      installedIn = ".local/bin",
      showsProcessesAsFiles = false,
      ...machine
    }: Partial<Machine> & { installedIn?: string | undefined; showsProcessesAsFiles?: boolean } = {},
  ): Promise<Scene> {
    const home = await mkdtemp("/tmp/estafette-pi-");
    await mkdir(`${home}/${installedIn}`, { recursive: true });
    await symlink(STAND_IN_ESTAFETTE, `${home}/${installedIn}/estafette`);
    const scene = new Scene(home, showsProcessesAsFiles ? { ...machine, processTree: `${home}/proc` } : machine);
    test.after(() => scene.#end());
    return scene;
  }

  /** Ends what the scene started, whichever ending fails, and only then wants no ending and no extension in any of its sessions to have failed. */
  async #end(): Promise<void> {
    this.#endings.push(() => rm(this.home, { recursive: true }));
    const failures = await failuresOfEndings(this.#endings);
    assert.deepEqual([...failures, ...[...this.#left, this.pi].flatMap((pi) => pi.failures)], []);
  }

  /** Loads the extension and starts a session, as pi does. */
  async startSession(reason: SessionStartEvent["reason"] = "startup"): Promise<void> {
    estafetteInPi(this.pi.api, this.machine);
    await this.pi.fire("session_start", { reason });
  }

  /** Leaves this pi as it is and starts a session in another. */
  async startSessionIn(pi: StandInPi): Promise<void> {
    this.#left.push(this.pi);
    this.pi = pi;
    await this.startSession();
  }

  /** Ends the session and starts the one that follows it in the same process, as pi does with a fresh extension. */
  async replaceSession(reason: "new" | "resume" | "fork", successor = new StandInPi()): Promise<void> {
    await this.pi.unload(reason, successor.file);
    this.#left.push(this.pi);
    this.pi = successor;
    await this.startSession(reason);
  }

  /** Reloads the extension within its session, as pi does with a fresh one. */
  async reload(): Promise<void> {
    await this.pi.unload("reload");
    await this.startSession("reload");
  }

  /** Starts the server the extension registered with pi, and waits until it listens. */
  async startServer(): Promise<StandInServer> {
    const config = this.pi.mcpServers.get("estafette");
    if (config === undefined || !("command" in config)) throw new Error("the extension registered no server");
    return this.#started([config.command, ...(config.args ?? [])]);
  }

  /** Has another process's listener take the socket of a server, as a container that shares the directory can. */
  async strangerListensInPlaceOf(server: StandInServer): Promise<{ client: Promise<Socket> }> {
    const path = `${this.socketDirectory}/${server.pid}.sock`;
    await rename(path, `${path}.of-the-server`);
    const stranger = createServer((client) => {
      client.resume();
      this.#endings.push(() => client.destroy());
    });
    this.#endings.push(() => stranger.close());
    const connected = once(stranger, "connection").then(([socket]) => socket as Socket);
    const client = within(EVENT_WITHIN_MS, "the extension connects to the stranger's socket", connected);
    stranger.listen(path);
    await once(stranger, "listening");
    return { client };
  }

  /** Has the machine's `ps` do what a shell script says, which finds the true one at `/bin/ps`. */
  async psDoes(script: string): Promise<void> {
    await mkdir(`${this.home}/bin`, { recursive: true });
    await writeFile(`${this.home}/bin/ps`, `#!/bin/sh\n${script}\n`, { mode: 0o755 });
  }

  /** Has the machine's `ps` give no answer, whose child keeps its output open even once `ps` is killed, and gives the wait for its process id. */
  async psHangs(): Promise<() => Promise<number>> {
    const directory = await mkdtemp("/tmp/estafette-pi-");
    const answer = `${directory}/answer`;
    const start = `${directory}/start`;
    execFileSync("mkfifo", [answer, start]);
    await this.psDoes(`echo $$ > "${start}"; cat "${answer}"; exit 1`);
    this.#endings.push(async () => {
      const endOfAnswer = await open(answer, constants.O_WRONLY | constants.O_NONBLOCK).catch(() => undefined);
      await endOfAnswer?.close();
      await rm(directory, { recursive: true });
    });
    return async () => Number(await readFromPipe(EVENT_WITHIN_MS, "the extension runs `ps`", start));
  }

  /** Shows a process as Linux's `/proc` does, in a tree of the test's own. */
  async #showInOwnTree({ pid }: StandInServer): Promise<void> {
    const directory = this.shownAt(pid);
    await mkdir(directory, { recursive: true });
    await writeFile(`${directory}/stat`, `${pid} (node) S ${this.machine.pid} 1 1`);
    await writeFile(`${directory}/cmdline`, ["node", `${this.home}/.local/bin/estafette`, "mcp", ""].join("\0"));
  }

  /** Where the scene's own tree shows a process. */
  shownAt(pid: number | undefined): string {
    return `${this.home}/proc/${pid}`;
  }

  /** The directory of the servers' sockets. */
  get socketDirectory(): string {
    return `${this.home}/estafette-${this.machine.uid}`;
  }

  /** Starts a server as another session does, so that it is no child of this process. */
  async startServerOfAnotherSession(): Promise<StandInServer> {
    return this.#started(["sh", "-c", '"$0" mcp; exit', `${this.home}/.local/bin/estafette`]);
  }

  async #started(command: readonly [string, ...string[]]): Promise<StandInServer> {
    const server = new StandInServer(command, { ...this.machine.environment, STAND_IN_UID: String(this.machine.uid) });
    this.#endings.push(() => server.end());
    await server.tells("listening");
    return server;
  }

  /** The time on the machine's clock. */
  get time(): number {
    return this.#now;
  }

  /** Whether the extension still looks for its server. */
  get isLooking(): boolean {
    return this.#looks.size > 0;
  }

  /** Lets the extension look for its server once more. */
  async look(): Promise<void> {
    await Promise.all([...this.#looks].filter((act) => !this.#underWay.has(act)).map((act) => this.#once(act)));
  }

  /** Does one repeated act, which the machine never does beside itself. */
  async #once(act: () => Promise<void>): Promise<void> {
    this.#underWay.add(act);
    await act();
    this.#underWay.delete(act);
  }

  /** Lets the time run out that the extension gives to what it waits for by now. */
  runOutOfPatience(): void {
    for (const patience of this.#patiences.splice(0)) patience.abort();
  }

  /** Lets the extension look a number of times. */
  async lookTimes(times: number): Promise<void> {
    for (let looks = 0; looks < times; looks += 1) await this.look();
  }

  /** Lets the extension look again and again until the session is as described, and fails naming the description. */
  async lookUntil(description: string, holds: () => boolean): Promise<void> {
    for (let looks = 0; !holds(); looks += 1) {
      if (looks === MOST_LOOKS) throw new Error(`not within ${MOST_LOOKS} looks: ${description}`);
      await this.look();
    }
  }

  /** The bodies of the messages the session keeps, in their order. */
  bodies(): string[] {
    return this.pi.shown.map((message) => textOf(message).split("\n").slice(1, -1).join("\n"));
  }

  /** What the person was told as a warning, in order. */
  warnings(): string[] {
    return this.pi.notices.filter(({ level }) => level === "warning").map(({ text }) => text);
  }

  /** Lets a time pass, after which the extension looks for its server. */
  async lookFor(milliseconds: number): Promise<void> {
    this.pass(milliseconds);
    await this.look();
  }

  /** Moves the clock. */
  pass(milliseconds: number): void {
    this.#now += milliseconds;
  }

  /** Starts a session with its server connected. */
  async connected(): Promise<StandInServer> {
    await this.startSession();
    const server = await this.startServer();
    if (this.machine.processTree === `${this.home}/proc`) await this.#showInOwnTree(server);
    await this.look();
    await server.tells("clientSince");
    return server;
  }

  /** Waits until the extension took every message handed to the server, and gives the number it goes on from. */
  async taken(server: StandInServer): Promise<unknown> {
    server.closeClients();
    await server.tells("clientLeft");
    await this.look();
    return server.tells("clientSince");
  }
}
