import { type ChildProcess, execFile, spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface, type Interface } from "node:readline";
import { promisify } from "node:util";

import { endProcess, until } from "./bounded.ts";

export const EVENT_WITHIN_MS = 30_000;
const PI = `${import.meta.dirname}/../node_modules/.bin/pi`;
const NAMED_SERVER = /^server: runs as process (\d+)$/m;

type Environment = Record<string, string>;
type JsonRecord = Record<string, unknown>;

/** A program that takes and gives one JSON object a line. */
class JsonLines {
  readonly records: JsonRecord[] = [];
  readonly process: ChildProcess;
  readonly #lines: Interface;

  constructor(program: string, parameters: string[], environment: Environment, directory: string) {
    this.process = spawn(program, parameters, { env: environment, cwd: directory, stdio: ["pipe", "pipe", "ignore"] });
    this.#lines = createInterface({ input: this.process.stdout! });
    this.#lines.on("line", (line) => this.records.push(JSON.parse(line)));
  }

  write(record: JsonRecord): void {
    this.process.stdin!.write(`${JSON.stringify(record)}\n`);
  }

  /** Waits for a record from a place in the order on, and fails naming what it waited for. */
  async next(description: string, from: number, holds: (record: JsonRecord) => boolean): Promise<JsonRecord> {
    const signal = AbortSignal.timeout(EVENT_WITHIN_MS);
    for (;;) {
      const found = this.records.slice(from).find(holds);
      if (found !== undefined) return found;
      await once(this.#lines, "line", { signal }).catch(() => {
        throw new Error(`not within ${EVENT_WITHIN_MS} ms: ${description}`);
      });
    }
  }

  end(): Promise<void> {
    return endProcess(this.process, EVENT_WITHIN_MS);
  }
}

/** The body in the text that pi shows of a message of another agent, which stands on its second line. */
function bodyOf(content: unknown): string | undefined {
  return String(content).split("\n")[1];
}

/** The real pi, driven over its RPC mode. */
export class RealPi {
  readonly #pi: JsonLines;
  #asked = 0;

  constructor(parameters: readonly string[], environment: Environment, directory: string) {
    this.#pi = new JsonLines(PI, ["--mode", "rpc", ...parameters], environment, directory);
  }

  /** Installs a package with pi's own command. */
  static async install(source: string, environment: Environment, directory: string): Promise<void> {
    const bound = { timeout: EVENT_WITHIN_MS, killSignal: "SIGKILL" } as const;
    await promisify(execFile)(PI, ["install", source], { env: environment, cwd: directory, ...bound });
  }

  get pid(): number | undefined {
    return this.#pi.process.pid;
  }

  /** What pi told of extensions that failed. */
  get failures(): string[] {
    return this.#pi.records.filter(({ type }) => type === "extension_error").map(({ error }) => String(error));
  }

  /** Sends one RPC command and waits for its answer. */
  async command(type: string, fields: JsonRecord = {}): Promise<JsonRecord> {
    this.#asked += 1;
    const id = `asked-${this.#asked}`;
    this.#pi.write({ id, type, ...fields });
    return this.#pi.next(`pi's answer to ${type}`, 0, (record) => record["type"] === "response" && record["id"] === id);
  }

  /** Marks this place in the order of pi's events and gives the wait for a later one. */
  mark(): (type: string, holds?: (record: JsonRecord) => boolean) => Promise<JsonRecord> {
    const from = this.#pi.records.length;
    return (type, holds = () => true) =>
      this.#pi.next(`pi's event ${type}`, from, (record) => record["type"] === type && holds(record));
  }

  /** Marks this place in the order of pi's events and gives the wait for a later message of another agent with this body. */
  markShown(): (body: string) => Promise<JsonRecord> {
    const after = this.mark();
    return (body) => after("message_end", ({ message }) => bodyOf((message as { content: unknown }).content) === body);
  }

  /** Has the model answer a prompt, and waits until the run is over. */
  async prompt(message: string): Promise<void> {
    const after = this.mark();
    await this.command("prompt", { message });
    await after("agent_settled");
  }

  /** Has the model call a tool, and gives what the tool answered. */
  async call(tool: string, parameters: JsonRecord): Promise<string> {
    const after = this.mark();
    await this.prompt(`call ${tool} ${JSON.stringify(parameters)}`);
    const { message } = await after("message_end", (event) => (event["message"] as { role: string }).role === "toolResult");
    return (message as { content: [{ text: string }] }).content[0].text;
  }

  /** The file pi keeps the session in. */
  async sessionFile(): Promise<string> {
    const { data } = (await this.command("get_state")) as { data: { sessionFile: string } };
    return data.sessionFile;
  }

  /** Types `/estafette` and gives what it says, with the process id of the server it names. */
  async askDoctor(): Promise<{ message: string; notifyType: string; server: number | undefined }> {
    const after = this.mark();
    await this.command("prompt", { message: "/estafette" });
    const notice = await after("extension_ui_request", ({ method }) => method === "notify");
    const message = String(notice["message"]);
    const [, pid] = NAMED_SERVER.exec(message) ?? [];
    return { message, notifyType: String(notice["notifyType"]), server: pid === undefined ? undefined : Number(pid) };
  }

  /** Types `/estafette` until it says that all is well, which it does once the extension follows the session's server. */
  askDoctorUntilWell(): ReturnType<RealPi["askDoctor"]> {
    return until(EVENT_WITHIN_MS, "/estafette says that all is well", async () => {
      const said = await this.askDoctor();
      return said.notifyType === "info" ? said : undefined;
    });
  }

  /** The bodies of the messages of other agents that the session keeps, in their order. */
  async bodiesOfPeers(): Promise<(string | undefined)[]> {
    const { data } = (await this.command("get_messages")) as {
      data: { messages: { role: string; customType?: string; content: string }[] };
    };
    return data.messages.filter(({ customType }) => customType === "estafette").map(({ content }) => bodyOf(content));
  }

  end(): Promise<void> {
    return this.#pi.end();
  }

  /** Kills pi as a crash does, leaving it no time to end anything. */
  async kill(): Promise<void> {
    const ended = once(this.#pi.process, "exit", { signal: AbortSignal.timeout(EVENT_WITHIN_MS) });
    this.#pi.process.kill("SIGKILL");
    await ended;
  }
}

/** Another member of the network, in a session of its own. */
export class Member {
  readonly #server: JsonLines;
  #asked = 0;

  private constructor(program: string, environment: Environment, directory: string) {
    this.#server = new JsonLines(program, ["mcp"], environment, directory);
  }

  /** Starts a member and joins it under a name. */
  static async joined(name: string, program: string, environment: Environment, directory: string): Promise<Member> {
    const member = new Member(program, environment, directory);
    const client = { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name, version: "0" } };
    await member.#ask("initialize", client);
    member.#server.write({ jsonrpc: "2.0", method: "notifications/initialized" });
    await member.#call("join", { name, new: true });
    return member;
  }

  /** Sends a message and waits until the other session's server has it. */
  async send(to: string, body: string): Promise<void> {
    const answer = await this.#call("send", { to, body });
    if (answer["delivered"] !== true) throw new Error(`send did not deliver: ${JSON.stringify(answer)}`);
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
    const { result } = (await this.#ask("tools/call", { name, arguments: parameters })) as { result: { isError?: boolean; content: [{ text: string }] } };
    if (result.isError) throw new Error(`${name} was refused: ${JSON.stringify(result)}`);
    return JSON.parse(result.content[0].text) as JsonRecord;
  }

  async #ask(method: string, params: JsonRecord): Promise<JsonRecord> {
    this.#asked += 1;
    const id = this.#asked;
    this.#server.write({ jsonrpc: "2.0", id, method, params });
    return this.#server.next(`the server's answer to ${method}`, 0, (record) => record["id"] === id);
  }
}
