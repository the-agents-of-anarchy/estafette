import { randomUUID } from "node:crypto";
import { EventEmitter } from "node:events";

import type {
  AgentSettledEvent,
  BeforeAgentStartEvent,
  ExtensionAPI,
  ExtensionCommandContext,
  ExtensionContext,
  InputEvent,
  InputEventResult,
  MessageRenderer,
  RegisteredCommand,
  TurnEndEvent,
  TurnEndEventResult,
} from "@earendil-works/pi-coding-agent";

import { seenAtAnEvent, within } from "./bounded.ts";

export const EVENT_WITHIN_MS = 10_000;

type Handler = (event: unknown, context: ExtensionContext) => unknown;
type McpServerConfig = Parameters<ExtensionAPI["registerMcpServer"]>[1];
type SentMessage = Parameters<ExtensionAPI["sendMessage"]>[0];
type SendOptions = Parameters<ExtensionAPI["sendMessage"]>[1];

export interface Notice {
  text: string;
  level: string | undefined;
}

/** One entry of the session: a message, or what moves the branch. */
type Entry =
  | ({ readonly type: "custom_message" } & SentMessage)
  | { readonly type: "message"; readonly message: { readonly role: "user" | "assistant" | "bashExecution"; readonly content: string; readonly stopReason?: Answer } }
  | { readonly type: "custom"; readonly customType: string; readonly data: unknown }
  | { readonly type: "compaction" | "branch_summary" | "context_edit" };
type Answer = "stop" | "toolUse" | "error" | "aborted";
/** What pi does about an answer that failed for good, where a person stops with Escape what it does to try again. */
type AfterFailure = "gives up" | "waits to try again" | "compacts to try again";
/** One loading of the extensions, whose context and API pi takes from them as it ends. */
interface Loading {
  isOver: boolean;
}
type PlacedEntry = Entry & { readonly id: string; readonly parentId: string | null };

/** What pi takes from nobody at this time, through no fault of an extension. */
class Refusal extends Error {}
const NO_SPACE_IS_LEFT = "ENOSPC: no space left on device, write";

/** Stands in for one pi session in every state a message can meet: its branch, what each request holds, and what a person is told. */
export class StandInPi {
  readonly id: string;
  /** Where pi keeps the session, or nothing for one it keeps in memory alone. */
  readonly file: string | undefined;
  readonly requests: string[][] = [];
  readonly notices: Notice[] = [];
  /** What pi prints of the prompts it refuses, and of the messages it could not keep. */
  readonly refusals: string[] = [];
  /** What pi prints of an extension that failed or asked for what it cannot do. */
  readonly failures: string[] = [];
  /** The servers that extensions registered, less the variables they are handed beside pi's own environment. */
  readonly mcpServers = new Map<string, McpServerConfig>();
  /** The variables that the extension hands to its server. */
  variablesOfTheServer: Readonly<Record<string, string>> = {};
  #handlers = new Map<string, Handler[]>();
  readonly #commands = new Map<string, Omit<RegisteredCommand, "name" | "sourceInfo">>();
  readonly #renderers = new Map<string, MessageRenderer<unknown>>();
  readonly #changes = new EventEmitter();
  readonly #entries: PlacedEntry[] = [];
  #leaf: string | null = null;
  #steering: SentMessage[] = [];
  #shownDuringRun: SentMessage[] = [];
  #isRunning = false;
  #isMovingBranch = false;
  #isSettling = false;
  #endsUnderWay = 0;
  #putOff: (() => void | Promise<void>)[] = [];
  serverInstructions: string | undefined = "Words of the server.";
  /** The tools pi declares to the model. */
  activeTools = ["read", "mcp__estafette__send"];
  /** The tools pi has of further MCP servers and extensions. */
  toolsOfOthers: string[] = [];
  /** Whether the extension asked pi to end the run. */
  isToldToAbort = false;
  /** Whether pi prints its last answer and ends, as `pi -p` does. */
  isPrinting = false;
  /** Whether pi runs a server of the person's in the place of the extension's, by the same name. */
  runsServerOfThePerson = false;
  #sendToolExposure = "direct";
  /** Ends the server that the extension registered, as pi does once it is taken back. */
  endServer: () => void = () => {};
  /** Makes pi fail once to keep a message that an extension hands it, as on a full disk, which it prints and tells the extension nothing of. */
  refusesTheNextMessage = false;
  /** Makes pi fail once to keep an entry of an extension's own, as on a full disk, which fails the extension that asks for it. */
  refusesTheNextEntry = false;
  /** Makes pi fail once to show a person a notice, which fails the extension that asks for it. */
  refusesTheNextNotice = false;
  /** Makes the next run fail before its first request. */
  failsTheNextRun = false;
  /** What happens inside a run between a turn's end and what follows it, as a compaction there or the wait before a retry. */
  betweenTurns: () => Promise<void> = async () => {};

  #loading: Loading = { isOver: false };

  constructor({ isInMemory = false, copiedFrom, openedAgain }: { isInMemory?: boolean; copiedFrom?: StandInPi; openedAgain?: StandInPi } = {}) {
    this.id = openedAgain?.id ?? randomUUID();
    this.file = isInMemory ? undefined : `/sessions/${this.id}.jsonl`;
    for (const { id: _, parentId: __, ...entry } of copiedFrom === undefined ? [] : copiedFrom.#entries) this.#place(entry);
  }

  /** The part of pi's API the extension is handed. */
  readonly #api = {
    on: (name: string, handler: Handler) => {
      this.#handlers.set(name, [...(this.#handlers.get(name) ?? []), handler]);
    },
    registerMcpServer: (name: string, config: McpServerConfig) => {
      const { env = {}, ...rest } = config as Extract<McpServerConfig, { command: string }>;
      this.variablesOfTheServer = env;
      this.mcpServers.set(name, rest);
      this.#sendToolExposure = "direct";
    },
    unregisterMcpServer: (name: string) => {
      if (!this.mcpServers.delete(name) || this.runsServerOfThePerson) return;
      this.#sendToolExposure = "hidden";
      this.endServer();
    },
    registerCommand: (name: string, command: Omit<RegisteredCommand, "name" | "sourceInfo">) =>
      this.#commands.set(name, command),
    registerMessageRenderer: (type: string, renderer: MessageRenderer<unknown>) => this.#renderers.set(type, renderer),
    appendEntry: (customType: string, data: unknown) => {
      if (this.refusesTheNextEntry) {
        this.refusesTheNextEntry = false;
        throw new Refusal(NO_SPACE_IS_LEFT);
      }
      this.#place({ type: "custom", customType, data: structuredClone(data) });
    },
    sendMessage: (message: SentMessage, options?: SendOptions) => this.#take(message, options),
    getActiveTools: () => this.activeTools.filter((name) => name !== "mcp__estafette__send" || this.#sendToolExposure !== "hidden"),
    getAllTools: () =>
      this.serverInstructions === undefined
        ? []
        : [
            { name: "read" },
            ...this.toolsOfOthers.map((name) => ({ name })),
            {
              name: "mcp__estafette__send",
              exposure: this.#sendToolExposure,
              namespace: { name: "mcp__estafette", instructions: this.serverInstructions },
            },
          ],
  } as unknown as ExtensionAPI;

  readonly #contextOfPi = withMode(() => (this.isPrinting ? "print" : "tui"), {
    isIdle: () => !this.#isRunning && !this.#isMovingBranch,
    abort: () => {
      this.isToldToAbort = true;
    },
    sessionManager: {
      getBranch: () => this.#branch(),
      getEntries: () => [...this.#entries],
      getSessionId: () => this.id,
      getSessionFile: () => this.file,
    },
    ui: {
      notify: (text: string, level?: string) => {
        if (this.refusesTheNextNotice) {
          this.refusesTheNextNotice = false;
          throw new Refusal("the screen takes nothing");
        }
        this.notices.push({ text, level });
        this.#changes.emit("change");
      },
    },
  }) as unknown as ExtensionCommandContext;

  /** The part of pi's API that extensions loaded by now are handed. */
  get api(): ExtensionAPI {
    return whileLoaded(this.#api, this.#loading);
  }

  get #context(): ExtensionCommandContext {
    return whileLoaded(this.#contextOfPi, this.#loading);
  }

  /** What `pi -p` prints once its prompts are over: the entry the session ends in where that is an answer, else nothing. */
  get printed(): string | undefined {
    const last = this.#branch().findLast(({ type }) => type === "message" || type === "custom_message");
    return last?.type === "message" && last.message.role === "assistant" ? last.message.content : undefined;
  }

  /** The notices that stand on a person's screen, where pi puts an information in the place of one right before it. */
  get onScreen(): readonly Notice[] {
    return this.notices.filter(({ level }, place) => level !== "info" || this.notices[place + 1]?.level !== "info");
  }

  /** What `/estafette` last told of the extension itself. */
  get lastReport(): Notice {
    return this.notices.findLast(({ text }) => /^program: /m.test(text))!;
  }

  /** Everything pi keeps of the session, on whatever branch. */
  get kept(): readonly object[] {
    return [...this.#entries];
  }

  /** The messages of extensions that a person sees on the branch the session goes on with. */
  get shown(): SentMessage[] {
    return this.#branch().filter(isMessage).filter(({ display }) => display);
  }

  /** How often a text of extensions stands in the session's file, on whatever branch. */
  timesInFile(text: string): number {
    return this.#entries.filter((entry) => isMessage(entry) && textOf(entry) === text).length;
  }

  /** Fires one of pi's events at the extensions loaded by now, one after another, and prints what one fails with. */
  async fire(name: string, event: object = {}): Promise<void> {
    const context = this.#context;
    for (const handler of this.#handlers.get(name) ?? []) await this.#ask(handler, { type: name, ...event }, context);
  }

  /** Asks one extension, whose failure pi prints and takes for no answer, as it does here with an answer that does not come. */
  async #ask(handler: Handler, event: { readonly type: string; readonly [field: string]: unknown }, context: ExtensionContext): Promise<unknown> {
    try {
      return await within(EVENT_WITHIN_MS, `an extension's answer to ${event.type}`, async () => handler(event, context));
    } catch (failure) {
      this.#print(failure);
      return undefined;
    }
  }

  #print(failure: unknown): void {
    (failure instanceof Refusal ? this.refusals : this.failures).push((failure as Error).message);
  }

  /** Tells the extensions that their session ends, for another in its place where there is one, or that they are loaded afresh, and lets go of them, though what is under way in one goes on. */
  async unload(reason: string, targetSessionFile?: string): Promise<void> {
    await this.fire("session_shutdown", { reason, targetSessionFile });
    this.#loading.isOver = true;
    this.#loading = { isOver: false };
    this.#handlers = new Map();
    this.mcpServers.clear();
  }

  /** Has the model call a tool, whose answer is to come. */
  async callTool(toolName: string, input: object): Promise<void> {
    await this.fire("tool_call", { toolName, input });
  }

  /** Has a tool answer a call of the model. */
  async answerCall(toolName: string, input: object, answer: string, { isError = false }: { isError?: boolean } = {}): Promise<void> {
    await this.fire("tool_result", { toolName, input, content: [{ type: "text", text: answer }], isError });
  }

  /** The words pi shows a person beside a command. */
  descriptionOf(command: string): string | undefined {
    return this.#commands.get(command)?.description;
  }

  /** Runs a command as a person types it. */
  async type(command: string): Promise<void> {
    await this.#commands.get(command)?.handler("", this.#context);
  }

  /** Draws a kept message as the screen shows it, colours left out. */
  draw(message: SentMessage): string {
    const theme = { fg: (_: string, text: string) => text, bg: (_: string, text: string) => text, bold: (text: string) => text };
    const renderer = this.#renderers.get(message.customType);
    const component = renderer?.(
      { role: "custom", timestamp: 0, ...message },
      { expanded: false, outputPad: 1 } as Parameters<typeof renderer>[1],
      theme as unknown as Parameters<typeof renderer>[2],
    );
    return (component?.render(100) ?? []).map((line) => line.trimEnd()).join("\n");
  }

  /** Takes a prompt as a person types it: put off while a run's end is handled, prepared by each extension, and refused beside a run or a compaction. */
  async prompt(text: string): Promise<void> {
    if (this.#isSettling) {
      this.#putOff.push(() => this.#prepare(text));
      return;
    }
    await this.#prepare(text).catch((failure) => this.#print(failure));
  }

  /** Keeps the output of a command a person runs with `!` in an idle session. */
  runCommandOfPerson(output: string): void {
    this.#place({ type: "message", message: { role: "bashExecution", content: output } });
  }

  /** Ends the running tool calls, after which pi asks the model again. */
  async finishTools(): Promise<void> {
    await this.#endTurn("toolUse", "completed");
    await this.betweenTurns();
    this.#request();
  }

  /** Ends the model's last answer, after which pi settles unless it is asked to go on. */
  async finishAnswer(): Promise<void> {
    const goesOn = await this.#endTurn("stop", "completed");
    await this.betweenTurns();
    if (goesOn || this.#steering.length > 0 || (await this.#boundary("agent_before_settle", "completed"))) this.#request();
    else await this.settle(false);
  }

  /** Ends the turn with an error of the model, after which pi settles, and does not say that a person stopped what it did to try again. */
  async failAnswer(then: AfterFailure = "gives up"): Promise<void> {
    await this.#endTurn("error", "error");
    if (then !== "gives up") this.#place({ type: "context_edit" });
    if (then === "compacts to try again") await this.fire("session_before_compact");
    await this.betweenTurns();
    if (then === "compacts to try again") await this.fire("session_compact_failed", { aborted: true });
    if (await this.#boundary("agent_before_settle", "error")) this.#request();
    else await this.settle(false);
  }

  /** Ends the turn with an error of the model, after which pi waits and asks once more. */
  async retryAnswer(): Promise<void> {
    await this.#endTurn("error", "error");
    await this.betweenTurns();
    this.#request();
  }

  /** Interrupts the model's answer as the Escape key does. */
  async escape(): Promise<void> {
    this.#steering = [];
    await this.#endTurn("aborted", "aborted");
    await this.settle(true);
  }

  /** Interrupts a run as the Escape key does once the model has answered, while pi compacts or an extension handles the run's end. */
  async escapeAnswered(): Promise<void> {
    await this.#endTurn("stop", "completed");
    await this.settle(true);
  }

  /** Interrupts a tool as the Escape key does, whose turn pi ends as completed before it ends the run as interrupted. */
  async escapeTool(): Promise<void> {
    this.#steering = [];
    await this.#endTurn("toolUse", "completed");
    await this.escape();
  }

  /** Ends the run, and once every extension took the end, starts one after another the runs put off meanwhile, of which one that is refused takes those behind it along. */
  async settle(aborted: boolean): Promise<void> {
    const endsAround = this.#endsUnderWay;
    this.#endsUnderWay += 1;
    this.#keepShownDuringRun();
    this.#isRunning = false;
    this.#isSettling = true;
    await this.fire("agent_settled", { aborted } satisfies Partial<AgentSettledEvent>);
    this.#isSettling = false;
    this.#changes.emit("change");
    try {
      for (const start of this.#putOff.splice(0)) {
        await start();
        await this.until("the end of a run put off", () => !this.#isRunning && this.#endsUnderWay === endsAround + 1);
      }
    } catch (failure) {
      this.#print(failure);
    }
    this.#endsUnderWay = endsAround;
    this.#changes.emit("change");
  }

  /** Begins a compaction outside a run, and gives its end, of which pi tells a failed one only once it is idle again. */
  async compact(): Promise<(ends?: "done" | "failed") => Promise<void>> {
    this.#isMovingBranch = true;
    await this.fire("session_before_compact");
    return async (ends = "done") => {
      if (ends === "done") {
        this.#place({ type: "compaction" });
        await this.fire("session_compact");
      }
      this.#isMovingBranch = false;
      if (ends === "failed") await this.fire("session_compact_failed");
    };
  }

  /** Begins a move in the tree back to the session's first message, which pi summarises first, and gives its end, of which a cancelled one has no event. */
  async moveInTree(): Promise<(ends: "moved" | "cancelled") => Promise<void>> {
    this.#isMovingBranch = true;
    await this.fire("session_before_tree");
    return async (ends) => {
      if (ends === "moved") {
        this.#leaf = this.#entries.find(({ type }) => type === "message")?.id ?? null;
        this.#place({ type: "branch_summary" });
      }
      this.#isMovingBranch = false;
      if (ends === "moved") await this.fire("session_tree");
    };
  }

  /** Moves back in the tree to before the last prompt, as pi does at once without a summary, also while a run's end is handled, but not during a run. */
  goBackBeforeTheLastPrompt(): void {
    if (this.#isRunning) throw new Error("Wait for the current response to finish before navigating the session tree.");
    const prompt = this.#branch().findLast((entry) => entry.type === "message" && entry.message.role === "user");
    this.#leaf = prompt?.parentId ?? null;
  }

  /** Goes on from an entry of the tree that a person picks, on whatever branch it stands. */
  goOnFrom(text: string): void {
    this.#leaf = this.#entries.find((entry) => isMessage(entry) && textOf(entry).includes(text))!.id;
  }

  /** Gives the sections the extension adds to the system prompt of a run. */
  async sectionsOfARun(): Promise<Record<string, string>> {
    const sections: Record<string, string> = {};
    const event = { systemPromptOptions: { sections } } as unknown as Partial<BeforeAgentStartEvent>;
    await this.fire("before_agent_start", event);
    return sections;
  }

  /** Waits until the session is as described, and fails naming the description. */
  async until(description: string, holds: () => boolean): Promise<void> {
    await seenAtAnEvent(EVENT_WITHIN_MS, description, this.#changes, "change", () => holds() || undefined);
  }

  async #prepare(text: string): Promise<void> {
    if (this.#isMovingBranch) throw new Refusal("pi takes no prompt during a compaction");
    let input = text;
    const context = this.#context;
    for (const handler of this.#handlers.get("input") ?? []) {
      const answer = (await this.#ask(handler, { type: "input", text: input, source: "interactive" } satisfies InputEvent, context)) as InputEventResult | undefined;
      if (answer?.action === "handled") return;
      if (answer?.action === "transform") input = answer.text;
    }
    if (this.#isRunning) throw new Refusal("pi takes no prompt that it prepared while another run began");
    await this.#startRun({ type: "message", message: { role: "user", content: input } });
  }

  #take(message: SentMessage, options: SendOptions): void {
    if (this.#isRunning && options?.triggerTurn !== false) this.#steering.push(message);
    else if (options?.triggerTurn) {
      if (this.#isSettling) this.#putOff.push(() => this.#take(message, options));
      else void this.#startRun({ type: "custom_message", ...message });
    } else if (this.#isRunning) this.#shownDuringRun.push(message);
    else this.#keepMessage(message);
  }

  /** Puts a message without a turn into the session, or prints that it could not be kept. */
  #keepMessage(message: SentMessage): void {
    if (!this.refusesTheNextMessage) return this.#place({ type: "custom_message", ...message });
    this.refusesTheNextMessage = false;
    this.#print(new Refusal(NO_SPACE_IS_LEFT));
  }

  async #startRun(start: Entry): Promise<void> {
    this.#isRunning = true;
    await this.fire("before_agent_start", { systemPromptOptions: { sections: {} } });
    this.#keepShownDuringRun();
    if (this.failsTheNextRun) {
      this.failsTheNextRun = false;
      this.#isRunning = false;
      this.#changes.emit("change");
      return;
    }
    this.#place(start);
    this.#request();
  }

  async #endTurn(answer: Answer, outcome: TurnEndEvent["outcome"]): Promise<boolean> {
    this.#place({ type: "message", message: { role: "assistant", content: "noted", stopReason: answer } });
    return this.#boundary("turn_end", outcome, answer === "toolUse" ? ["what the tool answered"] : []);
  }

  /** Asks each extension at an end inside a run whether to go on, which pi can only where something stands behind the last answer, and after an error at the run's end alone. */
  async #boundary(name: "turn_end" | "agent_before_settle", outcome: TurnEndEvent["outcome"], toolResults: readonly string[] = []): Promise<boolean> {
    let goesOn = false;
    const context = this.#context;
    for (const handler of this.#handlers.get(name) ?? []) {
      const answer = (await this.#ask(handler, { type: name, outcome, toolResults, entries: [], continue: goesOn }, context)) as TurnEndEventResult | undefined;
      goesOn = answer?.continue ?? goesOn;
    }
    this.#keepShownDuringRun();
    const last = this.#branch().findLast(({ type }) => type === "message" || type === "custom_message");
    const canGoOn = last?.type === "custom_message" || last === undefined;
    const heedsExtensions = outcome === "completed" || name === "agent_before_settle";
    if (goesOn && !canGoOn && heedsExtensions) this.failures.push(`${name} requested continuation without runnable model context`);
    return goesOn && canGoOn && heedsExtensions;
  }

  /** Puts an entry behind the last one of the branch. */
  #place(entry: Entry): void {
    const id = String(this.#entries.length + 1);
    this.#entries.push({ ...entry, id, parentId: this.#leaf });
    this.#leaf = id;
    this.#changes.emit("change");
  }

  #branch(): PlacedEntry[] {
    const branch: PlacedEntry[] = [];
    for (let id = this.#leaf; id !== null; id = branch[0]!.parentId) branch.unshift(this.#entries[Number(id) - 1]!);
    return branch;
  }

  /** Puts what was sent without a turn during a run into the session. */
  #keepShownDuringRun(): void {
    for (const message of this.#shownDuringRun.splice(0)) this.#keepMessage(message);
  }

  #request(): void {
    for (const message of this.#steering.splice(0, 1)) this.#place({ type: "custom_message", ...message });
    this.requests.push(
      this.#branch().flatMap((entry) => {
        if (isMessage(entry)) return textOf(entry);
        return entry.type === "message" && entry.message.role === "user" ? entry.message.content : [];
      }),
    );
    this.#changes.emit("change");
  }
}

/** Gives a part of pi the mode that pi runs in, read anew each time. */
function withMode<Part extends object>(mode: () => ExtensionContext["mode"], part: Part): Part {
  return Object.defineProperty(part, "mode", { get: mode });
}

/** The text of a message an extension sent. */
export function textOf(message: SentMessage): string {
  return typeof message.content === "string" ? message.content : "";
}

/** Gives the extensions a part of pi for as long as their loading lasts, after which whatever they ask of it fails. */
function whileLoaded<Part extends object>(part: Part, loading: Loading): Part {
  return new Proxy(part, {
    get(target, name) {
      if (loading.isOver) throw new Error("This extension ctx is stale after session replacement or reload");
      return Reflect.get(target, name);
    },
  });
}

function isMessage<Any extends { readonly type: string }>(entry: Any): entry is Extract<Any, { type: "custom_message" }> {
  return entry.type === "custom_message";
}
