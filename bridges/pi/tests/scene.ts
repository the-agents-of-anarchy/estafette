import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { constants, statSync } from "node:fs";
import { mkdir, mkdtemp, open, readFile, rename, rm, symlink, unlink, writeFile } from "node:fs/promises";
import { createServer, type Socket } from "node:net";
import type { TestContext } from "node:test";

import type { SessionStartEvent } from "@earendil-works/pi-coding-agent";

import { estafetteInPi } from "../extension.ts";
import type { Machine } from "../machine.ts";
import { type Ending, endOfProcess, failuresOfEndings, makePipe, nextEvent, undefinedAt, until, within } from "./bounded.ts";
import { JsonLines } from "./json-lines.ts";
import { EVENT_WITHIN_MS, StandInPi, textOf } from "./stand-in-pi.ts";

const STAND_IN_ESTAFETTE = `${import.meta.dirname}/stand-in-estafette.mjs`;
const PIDS_OF_A_PROGRAM_AND_ITS_CHILD = /^(\d+) (\d+)\n$/;
const FOLLOWED = "followed";
const JOIN_TOOL = "mcp__estafette__join";
const SENT_AT = Date.UTC(2026, 11, 27, 12, 3, 4);
/** What a shell script does that stands for a program: all that the stand-in for estafette does. */
export const DOES_AS_THE_STAND_IN = `'${STAND_IN_ESTAFETTE}' "$@"`;
/** The help of a program that is older than handed keys and than keepers. */
export const HELP_OF_AN_OLDER_PROGRAM = "echo '      --name <NAME>'";
const STAND_IN_KEEPER = '[ "$*" = doctor ] || exit 3\necho "cards: ok"';

/** Puts a shell script in the place of whatever stands at a path. */
export async function putScript(path: string, script: string): Promise<void> {
  await writeFile(`${path}.new`, `#!/bin/sh\n${script}\n`, { mode: 0o755 });
  await rename(`${path}.new`, path);
}

/** What the line by which a server tells whose it is says of its place in a network. */
type Membership = { readonly name: string } | { readonly joining: string } | { readonly not_joined: string };

/** What the tool `join` answered a call. */
export type JoinAnswer = { readonly answer: string; readonly isError: boolean };
/** The words by which the stand-in for the server names what it tells. */
type ServerEvent = "handed" | "lookedAt" | "listening" | "answered" | "clientSince" | "clientLeft" | "stoppedListening";

/** One run of the stand-in for `estafette mcp`, started and ended as pi does. */
export class StandInServer {
  readonly #lines: JsonLines;
  #delivered = 0;

  readonly isStartedAsNobody: boolean;

  constructor(command: readonly [string, ...string[]], environment: Machine["environment"]) {
    this.isStartedAsNobody = !command.includes("--name");
    this.#lines = new JsonLines(EVENT_WITHIN_MS, command, { env: environment, errors: "inherit" });
  }

  get pid(): number | undefined {
    return this.#lines.pid;
  }

  /** Waits for the next such event the server tells and gives what it says, and fails naming it. */
  async tells(name: ServerEvent): Promise<unknown> {
    const place = await this.#lines.next(`the server tells ${name}`, 0, (event) => name in event);
    return this.#lines.records.splice(place, 1)[0]![name];
  }

  /** Tells whether the server has told such an event that no test waited for. */
  hasTold(name: ServerEvent): boolean {
    return this.timesTold(name) > 0;
  }

  /** Counts the events of a name that the server has told and no test waited for. */
  timesTold(name: ServerEvent): number {
    return this.#lines.records.filter((event) => name in event).length;
  }

  /** Calls the tool `join` of the server and gives its answer, by which the server has also told its clients as whom it has joined, though the others know it by another name where one is given. */
  async join(input: object, knownAs?: string): Promise<JoinAnswer> {
    this.#order("join", { ...input, knownAs });
    return (await this.tells("answered")) as JoinAnswer;
  }

  /** Has the server tell its clients from now on what the line of a server says of its place in a network. */
  become(membership: Membership): void {
    this.#order("become", membership);
  }

  /** Hands the server one message for its inbox, sent to whom its line names, or, where that names nobody, to a member it is given. */
  deliver(from: string, body: string, to?: string): void {
    this.#hand("deliver", from, body, to);
  }

  /** Hands the server one message that comes to its inbox only as it ends. */
  deliverAsItEnds(from: string, body: string, to?: string): void {
    this.#hand("deliverAsItEnds", from, body, to);
  }

  #hand(order: string, from: string, body: string, to?: string): void {
    this.#delivered += 1;
    this.#order(order, {
      id: `${this.pid}-${this.#delivered}`,
      from,
      to,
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

  /** Closes each connection and refuses new ones, the process staying and a socket at its path. */
  async stopListening(): Promise<void> {
    this.#order("stopListening", EVENT_WITHIN_MS);
    await this.tells("stoppedListening");
  }

  /** Ends the server as pi does, by closing its standard input. */
  end(): Promise<void> {
    return this.#lines.end();
  }

  #order(order: string, value?: unknown): void {
    this.#lines.write({ order, value });
  }
}

/** The lines of `/estafette` that are the extension's own, where the messages of a server are shown and none is left out. */
export function linesOfTheExtension({ home }: Scene, { pid }: StandInServer): string[] {
  return [
    `program: estafette 0.2.1, at ${home}/.local/bin/estafette`,
    `server: runs as process ${pid}`,
    "messages: shown as they arrive",
    "left out: 0 by the limits (at most 10 a minute from one sender are shown, and no text twice within 30 seconds)",
  ];
}

/** A person's machine in a scratch directory, whose clock and whose waits the test moves. */
export class Scene {
  pi = new StandInPi();
  readonly home: string;
  machine: Machine;
  /** What happens on the machine during each pause of the extension. */
  onPause: () => void = () => {};
  #now = 0;
  readonly #patiences: AbortController[] = [];
  /** How long the extension gave to each thing it has waited for, in the order it asked. */
  readonly patiencesInMs: number[] = [];
  readonly #looks = new Set<() => Promise<void>>();
  readonly #underWay = new Set<() => Promise<void>>();
  readonly #left: StandInPi[] = [];
  /** The server that the session's agent has joined by. */
  #joinedBy: StandInServer | undefined;
  readonly #endings: Ending[] = [];

  private constructor(home: string, machine: Partial<Machine>, variables: Machine["environment"]) {
    this.home = home;
    this.#endings.push({ of: home, end: () => rm(home, { recursive: true }) });
    this.machine = {
      piVersion: "1.12.0",
      pid: process.pid,
      uid: process.getuid?.(),
      environment: { HOME: home, PATH: `${home}/bin:${process.env["PATH"]}`, XDG_RUNTIME_DIR: home, ...variables },
      processTree: process.platform === "linux" ? "/proc" : undefined,
      leftBySessions: new Map(),
      newSessionMark: () => randomUUID(),
      now: () => this.#now,
      pause: async (milliseconds) => {
        this.pass(milliseconds);
        this.onPause();
      },
      isFile: (path) => statSync(path, { throwIfNoEntry: false })?.isFile() === true,
      every: (_, act) => {
        this.#looks.add(act);
        return () => {
          this.#looks.delete(act);
        };
      },
      giveUpAfter: (milliseconds) => {
        this.patiencesInMs.push(milliseconds);
        const patience = new AbortController();
        this.#patiences.push(patience);
        return patience.signal;
      },
      ...machine,
    };
  }

  /** Sets up a machine, with the stand-ins for estafette and its keeper where the installer puts the programs unless told otherwise, with further variables in pi's environment, and with a tree of processes of its own where that is wanted. */
  static async of(
    test: TestContext,
    {
      installedIn = ".local/bin",
      showsProcessesAsFiles = false,
      variables = {},
      ...machine
    }: Partial<Machine> & { installedIn?: string | undefined; showsProcessesAsFiles?: boolean; variables?: Machine["environment"] } = {},
  ): Promise<Scene> {
    const home = await mkdtemp("/tmp/estafette-pi-");
    await mkdir(`${home}/${installedIn}`, { recursive: true });
    await symlink(STAND_IN_ESTAFETTE, `${home}/${installedIn}/estafette`);
    await putScript(`${home}/${installedIn}/estafette-keeper`, STAND_IN_KEEPER);
    const scene = new Scene(home, showsProcessesAsFiles ? { ...machine, processTree: `${home}/proc` } : machine, variables);
    test.after(() => scene.#end());
    return scene;
  }

  /** Ends what the scene started, the latest first and whichever ending fails, and only then wants no ending and no extension in any of its sessions to have failed. */
  async #end(): Promise<void> {
    const failures = await failuresOfEndings(EVENT_WITHIN_MS, this.#endings);
    assert.deepEqual([...failures, ...[...this.#left, this.pi].flatMap((pi) => pi.failures)], []);
  }

  /** pi is started from here on with this member's key in its environment, or with none. */
  handsKey(key: string | undefined): void {
    this.hands({ ESTAFETTE_KEY: key });
  }

  /** pi is started from here on with these variables in its environment, or without those that are nothing. */
  hands(variables: Machine["environment"]): void {
    this.machine = { ...this.machine, environment: { ...this.machine.environment, ...variables } };
  }

  /** Loads the extension and starts a session, as pi does. */
  async startSession(reason: SessionStartEvent["reason"] = "startup"): Promise<void> {
    await this.#load();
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
    await this.#leaveTo(reason, successor);
    await this.startSession(reason);
  }

  /** Ends the session and loads the extension for the one that follows it, which does not start yet, as while pi waits for an extension that is told of the start before this one. */
  async replaceSessionWithoutStart(reason: "new" | "fork", successor = new StandInPi()): Promise<void> {
    await this.#leaveTo(reason, successor);
    await this.#load();
  }

  /** Ends the session for another in its place. */
  async #leaveTo(reason: string, successor: StandInPi): Promise<void> {
    await this.pi.unload(reason, successor.file);
    this.#left.push(this.pi);
    this.pi = successor;
  }

  /** Loads the extension for the session, which has a server of its own from then on. */
  #load(): Promise<void> {
    this.#joinedBy = undefined;
    return estafetteInPi(this.pi.api, this.machine);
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
    const server = await this.#started([config.command, ...(config.args ?? [])], this.pi.variablesOfTheServer);
    this.pi.endServer = () => void server.end();
    return server;
  }

  /** Starts the server the extension registered with pi, and waits until it has joined, as ben where it is started as nobody. */
  async startServerThatHasJoined(): Promise<StandInServer> {
    const server = await this.startServer();
    if (server.isStartedAsNobody) await server.join({ name: "ben" });
    return server;
  }

  /** Starts a server as pi starts one that the person registered by hand, on a program of their own naming, and waits until it has joined as ben. */
  async startServerThePersonRegistered(): Promise<StandInServer> {
    const server = await this.startServerThePersonRegisteredThatJoinsNobody();
    await server.join({ name: "ben" });
    return server;
  }

  /** Starts a server as pi starts one that the person registered by hand, whose tool `join` nobody calls. */
  async startServerThePersonRegisteredThatJoinsNobody(): Promise<StandInServer> {
    const directory = await mkdtemp(`${this.home}/of-the-person-`);
    await symlink(STAND_IN_ESTAFETTE, `${directory}/estafette`);
    return this.#started([`${directory}/estafette`, "mcp"]);
  }

  /** Has another process's listener take the socket of a server, as a container that shares the directory can, which says that it is no session's, and gives the first client that follows it. */
  async strangerListensInPlaceOf(server: StandInServer): Promise<{ client: Promise<Socket> }> {
    const path = `${this.socketDirectory}/${server.pid}.sock`;
    await rename(path, `${path}.of-the-server`);
    const stranger = createServer((client) => {
      client.setEncoding("utf8").on("data", (line: string) => {
        client.write('{"name":"ben","network":"local"}\n');
        if ("since" in JSON.parse(line)) stranger.emit(FOLLOWED, client);
        else client.end();
      });
      this.#endings.push({ of: "the stranger's client", end: () => client.destroy() });
    });
    this.#endings.push({ of: "the stranger", end: () => stranger.close() });
    const client = nextEvent(EVENT_WITHIN_MS, "the extension follows the stranger's socket", stranger, FOLLOWED).then(([socket]) => socket as Socket);
    const listening = nextEvent(EVENT_WITHIN_MS, "the stranger listens", stranger, "listening");
    stranger.listen(path);
    await listening;
    return { client };
  }

  /** Has the machine's estafette, where the installer puts it, do what a shell script says, and another when asked for help. */
  async estafetteDoes(script: string, onHelp = DOES_AS_THE_STAND_IN): Promise<void> {
    await putScript(`${this.home}/.local/bin/estafette`, `if [ "$1" = help ]; then ${onHelp}; exit; fi\n${script}`);
  }

  /** Has the keeper beside that estafette do what a shell script says. */
  async keeperDoes(script: string): Promise<void> {
    await putScript(`${this.home}/.local/bin/estafette-keeper`, script);
  }

  /** Has the machine's `ps` do what a shell script says, which finds the true one at `/bin/ps`. */
  async psDoes(script: string): Promise<void> {
    await mkdir(`${this.home}/bin`, { recursive: true });
    await writeFile(`${this.home}/bin/ps`, `#!/bin/sh\n${script}\n`, { mode: 0o755 });
  }

  /** Has the machine's `ps` give no answer, whose child keeps its output open even once `ps` is killed, and gives the wait for the process id of `ps`. */
  psHangs(): Promise<() => Promise<number>> {
    return this.leavesAChild("ps", "wait; exit 1");
  }

  /** Has a program of the machine, or estafette asked for help alone, do what a shell script says, leave a child that keeps its output open and then go on as another says, and gives the wait for the process id of the program. */
  async leavesAChild(program: "ps" | "estafette" | "the help of estafette" | "estafette-keeper", then: string, before = ":"): Promise<() => Promise<number>> {
    const directory = await mkdtemp("/tmp/estafette-pi-");
    this.#endings.push({ of: directory, end: () => rm(directory, { recursive: true }) });
    const answer = `${directory}/answer`;
    await makePipe(EVENT_WITHIN_MS, answer);
    const heldOpen = await open(answer, constants.O_RDWR | constants.O_NONBLOCK);
    const pids = async () => PIDS_OF_A_PROGRAM_AND_ITS_CHILD.exec((await readFile(`${directory}/pids`, "utf8").catch(undefinedAt("ENOENT"))) ?? "")?.slice(1).map(Number);
    this.#endings.push({
      of: `the \`${program}\` that leaves a child, with that child`,
      end: async () => {
        await unlink(answer);
        await heldOpen.close();
        const left = ((await pids()) ?? []).map((pid) => ({ of: `process ${pid}`, end: () => endOfProcess(EVENT_WITHIN_MS, pid) }));
        assert.deepEqual(await failuresOfEndings(EVENT_WITHIN_MS, left), []);
      },
    });
    const script = `${before}; cat "${answer}" & echo "$$ $!" > "${directory}/pids"; ${then}`;
    const has = {
      ps: () => this.psDoes(script),
      estafette: () => this.estafetteDoes(script),
      "the help of estafette": () => this.estafetteDoes(DOES_AS_THE_STAND_IN, script),
      "estafette-keeper": () => this.keeperDoes(script),
    };
    await has[program]();
    return async () => (await until(EVENT_WITHIN_MS, `the extension runs \`${program}\``, pids))[0]!;
  }

  /** Shows a server as Linux's `/proc` does, in a tree of the test's own, as a child of the process given. */
  async showsProcess(pid: number | undefined, { parent }: { parent: number }): Promise<void> {
    const directory = this.shownAt(pid);
    await mkdir(directory, { recursive: true });
    await writeFile(`${directory}/stat`, `${pid} (node) S ${parent} 1 1`);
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

  async #started(command: readonly [string, ...string[]], variables: Machine["environment"] = {}): Promise<StandInServer> {
    const server = new StandInServer(command, { ...this.machine.environment, ...variables, STAND_IN_UID: String(this.machine.uid) });
    this.#endings.push({ of: `the server ${server.pid}`, end: () => server.end() });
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
    await within(EVENT_WITHIN_MS, "the look of the extension is over", (givenUp) => {
      givenUp.addEventListener("abort", () => this.runOutOfPatience());
      return Promise.all([...this.#looks].filter((act) => !this.#underWay.has(act)).map((act) => this.#doApart(act)));
    });
  }

  /** Does one repeated act, which the machine never does beside itself. */
  async #doApart(act: () => Promise<void>): Promise<void> {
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
    return this.connectServer();
  }

  /** Starts the server of the session that stands, which joins as ben unless it is started as somebody, and waits until the extension reads its inbox. */
  async connectServer(): Promise<StandInServer> {
    const server = await this.startServerThatHasJoined();
    if (this.machine.processTree === `${this.home}/proc`) await this.showsProcess(server.pid, { parent: this.machine.pid });
    await this.look();
    await server.tells("clientSince");
    return server;
  }

  /** Has the agent call `join` of the session's server, though the others know it by another name where one is given, and gives the answer once the extension has it and has taken what the server tells its clients. */
  async joins(input: object, knownAs?: string): Promise<JoinAnswer> {
    if (this.#joinedBy === undefined) {
      this.#joinedBy = await this.startServer();
      await this.look();
      await this.#joinedBy.tells("clientSince");
    }
    await this.pi.callTool(JOIN_TOOL, input);
    const { answer, isError } = await this.#joinedBy.join(input, knownAs);
    await this.taken(this.#joinedBy);
    await this.pi.answerCall(JOIN_TOOL, input, answer, { isError });
    return { answer, isError };
  }

  /** Gives the server that the session's agent has joined by. */
  get joinedBy(): StandInServer {
    assert.ok(this.#joinedBy !== undefined, "no agent has joined in this session");
    return this.#joinedBy;
  }

  /** Waits until the extension took every message handed to the server, and gives the number it goes on from. */
  async taken(server: StandInServer): Promise<unknown> {
    server.closeClients();
    await server.tells("clientLeft");
    await this.look();
    return server.tells("clientSince");
  }
}
