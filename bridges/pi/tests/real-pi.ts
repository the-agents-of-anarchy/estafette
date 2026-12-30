import assert from "node:assert/strict";
import { rm, writeFile } from "node:fs/promises";

import { endOfProcess, makePipe, run, until } from "./bounded.ts";
import { JsonLines, type JsonRecord } from "./json-lines.ts";

export const EVENT_WITHIN_MS = 30_000;
const PI = `${import.meta.dirname}/../node_modules/.bin/pi`;
const DOCTORS_ANSWER = /^program: /;
const NAMED_SERVER = /^server: runs as process (\d+)$/m;
const LEFT_OUT_BY_LIMITS = /^left out: .*?(\d+) by the limits /m;

/** The file that stands in a home while the harness asks `/estafette` for itself, beside which the home's keeper gives its doctor's word at once. */
export function flagOfTheHarnessIn(home: string): string {
  return `${home}/harness-asks`;
}

type Environment = Record<string, string>;

/** What a member sends to a session, by the name the members know that by. */
export interface Message {
  readonly from: Member;
  readonly to: string;
  readonly body: string;
}

/** What `/estafette` says, with the process id of the server it names and the number of messages that the limits left out. */
interface DoctorsAnswer {
  readonly message: string;
  readonly server: number | undefined;
  readonly leftOutByLimits: number;
}

/** How the command line of a server that the extension started goes, up to the member it comes back as. */
export const STARTED_WITH_THE_KEEPER = " mcp --keeper \\S+/estafette-keeper";

/** The command line of a process. */
export async function commandOf(pid: number): Promise<string> {
  return (await run(EVENT_WITHIN_MS, `the command line of process ${pid}`, ["/bin/ps", "-o", "args=", "-p", String(pid)])).trim();
}

/** The first line of the body in the text that pi shows of a message of another agent, which stands on that text's second line. */
function firstLineOfBody(content: unknown): string | undefined {
  return String(content).split("\n")[1];
}

/** The real pi, driven over its RPC mode. */
export class RealPi {
  readonly #pi: JsonLines;
  readonly #flagOfTheHarness: string;
  readonly #broughtAbout: string[] = [];
  #asked = 0;

  /** Starts pi in a home, by parameters of its command line. */
  constructor(parameters: readonly string[], environment: Environment, home: string) {
    this.#flagOfTheHarness = flagOfTheHarnessIn(home);
    this.#pi = new JsonLines(EVENT_WITHIN_MS, [PI, "--mode", "rpc", ...parameters], { env: environment, cwd: home, errors: "ignore" });
  }

  /** Installs a package with pi's own command. */
  static async install(source: string, environment: Environment, directory: string): Promise<void> {
    await run(EVENT_WITHIN_MS, `pi has installed ${source}`, [PI, "install", source], { env: environment, cwd: directory });
  }

  /** Has pi answer a prompt on its standard output and end, and gives what it printed. */
  static run(parameters: readonly string[], environment: Environment, directory: string): Promise<string> {
    return run(EVENT_WITHIN_MS, "pi has printed its answer", [PI, ...parameters], { env: environment, cwd: directory });
  }

  /** What pi told of extensions that failed, less what a test brought about. */
  get failures(): string[] {
    return this.#pi.records
      .filter(({ type }) => type === "extension_error")
      .map(({ error }) => String(error))
      .filter((error) => !this.#broughtAbout.some((words) => error.includes(words)));
  }

  /** Waits until pi tells of a failure with these words that the test brings about. */
  async tellsOfFailure(words: string): Promise<void> {
    this.#broughtAbout.push(words);
    await this.#pi.next(`pi tells of the failure ${words}`, 0, ({ type, error }) => type === "extension_error" && String(error).includes(words));
  }

  /** Everything pi has told over its RPC mode, as one text. */
  get told(): string {
    return JSON.stringify(this.#pi.records);
  }

  /** Sends one RPC command and gives the data of pi's answer, failing where pi refuses it. */
  async command<Data>(type: string, fields: JsonRecord = {}): Promise<Data> {
    this.#asked += 1;
    const id = `asked-${this.#asked}`;
    this.#pi.write({ id, type, ...fields });
    const place = await this.#pi.next(`pi's answer to ${type}`, 0, (record) => record["type"] === "response" && record["id"] === id);
    const { success, error, data } = this.#pi.records[place]!;
    if (success !== true) throw new Error(`pi refused ${type}: ${error}`);
    return data as Data;
  }

  /** Marks this place in the order of pi's events and gives the wait for the next one of a type, each behind the one waited for before. */
  mark(): (type: string, holds?: (record: JsonRecord) => boolean) => Promise<JsonRecord> {
    let from = this.#pi.records.length;
    return async (type, holds = () => true) => {
      const place = await this.#pi.next(`pi's event ${type}`, from, (record) => record["type"] === type && holds(record));
      from = place + 1;
      return this.#pi.records[place]!;
    };
  }

  /** Gives pi a prompt, and the wait for what pi tells from there on. */
  async begin(message: string): Promise<ReturnType<RealPi["mark"]>> {
    const after = this.mark();
    await this.command("prompt", { message });
    return after;
  }

  /** Gives pi a prompt while it ends a run, which it puts off and never answers, and waits until it has taken that. */
  async putsOff(message: string): Promise<void> {
    this.#pi.write({ type: "prompt", message });
    await this.#hasTakenWhatWasSent();
  }

  /** Has the model answer a prompt, and waits until the run is over. */
  async prompt(message: string): Promise<void> {
    const after = await this.begin(message);
    await after("agent_settled");
  }

  /** Has the model call a tool, and gives what the tool answered once the run is over. */
  async call(tool: string, parameters: JsonRecord): Promise<string> {
    const after = await this.begin(`call ${tool} ${JSON.stringify(parameters)}`);
    const { message } = await after("message_end", (event) => (event["message"] as { role: string }).role === "toolResult");
    await after("agent_settled");
    return (message as { content: [{ text: string }] }).content[0].text;
  }

  /** Waits from now on until pi shows a message with this body, and gives the wait for what pi tells from there on. */
  async shown(body: string): Promise<ReturnType<RealPi["mark"]>> {
    const after = this.mark();
    await after("message_end", ({ message }) => firstLineOfBody((message as { content: unknown }).content) === body);
    return after;
  }

  /** Has a member send a message, and waits until pi shows it. */
  async shows(message: Message): Promise<void> {
    await this.#shown(message);
  }

  /** Has a member send a message, and waits until pi shows it and the run it wakes is over. */
  async answers(message: Message): Promise<void> {
    const after = await this.#shown(message);
    await after("agent_settled");
  }

  /** Has a member send a message that is not to be shown yet, and waits until the extension holds it, which `/estafette` tells by counting as left out the repeat sent behind it. */
  async holds({ from, to, body }: Message): Promise<void> {
    const { leftOutByLimits: before } = await this.#askExtension();
    await from.send(to, body);
    await from.send(to, body);
    await until(EVENT_WITHIN_MS, `the extension holds "${body}"`, async () => ((await this.#askExtension()).leftOutByLimits > before ? true : undefined));
  }

  /** Says yes to what an extension asks the person in one of pi's events. */
  agree({ id }: JsonRecord): void {
    this.#pi.write({ type: "extension_ui_response", id, confirmed: true });
  }

  /** The file pi keeps the session in. */
  async sessionFile(): Promise<string> {
    return (await this.command<{ sessionFile: string }>("get_state")).sessionFile;
  }

  /** Types `/estafette` and gives what it says. */
  async askDoctor(): Promise<DoctorsAnswer> {
    const after = await this.begin("/estafette");
    const notice = await after("extension_ui_request", ({ method, message }) => method === "notify" && DOCTORS_ANSWER.test(String(message)));
    const message = String(notice["message"]);
    const server = NAMED_SERVER.exec(message)?.[1];
    return { message, server: server === undefined ? undefined : Number(server), leftOutByLimits: Number(LEFT_OUT_BY_LIMITS.exec(message)?.[1]) };
  }

  /** Waits until `/estafette` names the server whose messages are shown, and gives its process id. */
  server(): Promise<number> {
    return until(EVENT_WITHIN_MS, "/estafette names the server", async () => (await this.#askExtension()).server);
  }

  /** Waits until what the extension itself knows, by `/estafette`, is what a test waits for, and gives that answer. */
  tells(awaited: string, holds: (answer: DoctorsAnswer) => boolean): Promise<DoctorsAnswer> {
    return until(EVENT_WITHIN_MS, awaited, async () => {
      const answer = await this.#askExtension();
      return holds(answer) ? answer : undefined;
    });
  }

  /** Has an act end the session's server, and gives a time by which that has ended. */
  async serverEndedBy(act: () => Promise<unknown>): Promise<number> {
    const server = await this.server();
    await act();
    await endOfProcess(EVENT_WITHIN_MS, server);
    return Date.now();
  }

  /** The first lines of the messages of other agents that the session keeps, in their order. */
  async bodiesOfPeers(): Promise<(string | undefined)[]> {
    const { messages } = await this.command<{ messages: { customType?: string; content: string }[] }>("get_messages");
    return messages.filter(({ customType }) => customType === "estafette").map(({ content }) => firstLineOfBody(content));
  }

  end(): Promise<void> {
    return this.#pi.end();
  }

  /** Kills pi as a crash does, leaving it no time to end anything. */
  kill(): Promise<void> {
    return this.#pi.kill();
  }

  /** Types `/estafette` for what the extension itself knows, without the seconds in which the keeper's doctor looks for other members. */
  async #askExtension(): Promise<DoctorsAnswer> {
    await writeFile(this.#flagOfTheHarness, "");
    try {
      return await this.askDoctor();
    } finally {
      await rm(this.#flagOfTheHarness, { force: true });
    }
  }

  /** Waits until pi has taken every line written to it, since it takes them in their order and answers this one. */
  async #hasTakenWhatWasSent(): Promise<void> {
    await this.command("get_state");
  }

  /** Has a member send a message, waits until pi shows it, and gives the wait for what pi tells from there on. */
  async #shown({ from, to, body }: Message): Promise<ReturnType<RealPi["mark"]>> {
    const [after] = await Promise.all([this.shown(body), from.send(to, body)]);
    return after;
  }
}

/** Has a member send ben a message in a run that the person then stops, so that ben's session shows it and his model has not answered it. */
export async function leaveUnanswered(pi: RealPi, from: Member, body: string, pipe: string): Promise<void> {
  await makePipe(EVENT_WITHIN_MS, pipe);
  const running = await pi.begin(`call bash {"command":"cat ${pipe}"}`);
  await running("tool_execution_start");
  await pi.holds({ from, to: "ben", body });
  await pi.command("abort");
  await running("agent_settled");
  assert.equal((await pi.bodiesOfPeers()).at(-1), body);
}

/** Another member of the network, in a session of its own. */
export class Member {
  readonly #server: JsonLines;
  #asked = 0;

  /** Starts a member's server by its command line, which belongs to no name until it joins. */
  constructor(commandLine: readonly [string, ...string[]], environment: Environment, directory: string) {
    this.#server = new JsonLines(EVENT_WITHIN_MS, commandLine, { env: environment, cwd: directory, errors: "ignore" });
  }

  /** Introduces the member to its server and joins it under a name. */
  async join(name: string): Promise<void> {
    const client = { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name, version: "0" } };
    await this.#ask("initialize", client);
    this.#server.write({ jsonrpc: "2.0", method: "notifications/initialized" });
    await this.#call("join", { name, new: true });
  }

  /** Sends a message once to a member that is here, and waits until the other session's server has it. */
  async send(to: string, body: string): Promise<void> {
    await this.hears(to);
    const answer = await this.#call("send", { to, message: body });
    if (answer["delivered"] !== true) throw new Error(`send did not deliver: ${JSON.stringify(answer)}`);
  }

  /** Waits until this member lists another as here that it has heard at a time or later, by which a server that ended before is told from the next one of its name. */
  async hears(name: string, since = 0): Promise<void> {
    await until(EVENT_WITHIN_MS, `${name} is here and heard since ${new Date(since).toISOString()}`, async () => {
      if (!(await this.here()).includes(name)) return undefined;
      const { last_heard: lastHeard } = (await this.#call("peers", { name })) as { last_heard: string };
      return Date.parse(lastHeard) >= since ? true : undefined;
    });
  }

  /** Sends a message to a member again and again until its server takes it, which it does before it has joined. */
  async sendUntilTaken(to: string, body: string): Promise<void> {
    await until(EVENT_WITHIN_MS, `${to} is sent "${body}"`, async () => (await this.#answerOf("send", { to, message: body })).answer["delivered"] === true || undefined);
  }

  /** Sends a message once to a member, for whose session the extension takes messages by then. */
  async sendToTheExtension(to: string, body: string): Promise<void> {
    await until(EVENT_WITHIN_MS, `the extension takes the messages of ${to}`, async () => {
      const { here, not_attached: notAttached = [] } = (await this.#call("peers", {})) as { here: { name: string }[]; not_attached?: string[] };
      return here.some(({ name }) => name === to) && !notAttached.includes(to) ? true : undefined;
    });
    await this.send(to, body);
  }

  /** Waits until this member lists another as here no more. */
  async hearsNoMore(name: string): Promise<void> {
    await until(EVENT_WITHIN_MS, `${name} is gone`, async () => ((await this.here()).includes(name) ? undefined : true));
  }

  /** The names of the members that are here now. */
  async here(): Promise<string[]> {
    const { here } = (await this.#call("peers", {})) as { here: { name: string }[] };
    return here.map(({ name }) => name);
  }

  end(): Promise<void> {
    return this.#server.end();
  }

  async #call(name: string, parameters: JsonRecord): Promise<JsonRecord> {
    const { answer, isError } = await this.#answerOf(name, parameters);
    if (isError) throw new Error(`${name} was refused: ${JSON.stringify(answer)}`);
    return answer;
  }

  /** Calls a tool of the member's server, and gives what it answered, though that is a refusal. */
  async #answerOf(name: string, parameters: JsonRecord): Promise<{ readonly answer: JsonRecord; readonly isError: boolean }> {
    const { result } = (await this.#ask("tools/call", { name, arguments: parameters })) as { result: { isError?: boolean; content: [{ text: string }] } };
    return { answer: JSON.parse(result.content[0].text) as JsonRecord, isError: result.isError === true };
  }

  async #ask(method: string, params: JsonRecord): Promise<JsonRecord> {
    this.#asked += 1;
    const id = this.#asked;
    this.#server.write({ jsonrpc: "2.0", id, method, params });
    const answer = this.#server.records[await this.#server.next(`the server's answer to ${method}`, 0, (record) => record["id"] === id)]!;
    if (answer["result"] === undefined) throw new Error(`${method} failed: ${JSON.stringify(answer)}`);
    return answer;
  }
}
