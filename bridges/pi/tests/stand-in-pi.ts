import { execFile } from "node:child_process";
import { EventEmitter, once } from "node:events";
import { promisify } from "node:util";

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
  SessionBoundaryDraft,
  TurnEndEvent,
  TurnEndEventResult,
} from "@earendil-works/pi-coding-agent";

const EVENT_WITHIN_MS = 10_000;
const REFUSED_WHILE_COMPACTING = new Error("pi takes no prompt during a compaction");

type Handler = (event: unknown, context: ExtensionContext) => unknown;
type McpServerConfig = Parameters<ExtensionAPI["registerMcpServer"]>[1];
type SentMessage = Parameters<ExtensionAPI["sendMessage"]>[0];
type SendOptions = Parameters<ExtensionAPI["sendMessage"]>[1];

export interface Notice {
  text: string;
  level: string | undefined;
}

/** Stands in for one pi session: what it keeps, what each request holds, and what a person is told. */
export class StandInPi {
  readonly kept: SentMessage[] = [];
  readonly requests: string[][] = [];
  readonly notices: Notice[] = [];
  readonly mcpServers = new Map<string, McpServerConfig>();
  readonly #handlers = new Map<string, Handler[]>();
  readonly #commands = new Map<string, Omit<RegisteredCommand, "name" | "sourceInfo">>();
  readonly #renderers = new Map<string, MessageRenderer<unknown>>();
  readonly #changes = new EventEmitter();
  #steering: SentMessage[] = [];
  #state: "idle" | "running" | "compacting" = "idle";
  #settling = false;
  #endsUnderWay = 0;
  #putOff: (() => void | Promise<void>)[] = [];
  serverInstructions: string | undefined = "Take a card.";
  /** What an extension that pi asked before hands over at each turn's end. */
  entriesOfAnotherExtension: SentMessage[] = [];
  /** Makes pi lose what it is handed next, as a run that cannot start or another extension's answer does. */
  losesTheNext = false;

  /** The part of pi's API the extension is handed. */
  readonly api = {
    on: (name: string, handler: Handler) => {
      this.#handlers.set(name, [...(this.#handlers.get(name) ?? []), handler]);
    },
    registerMcpServer: (name: string, config: McpServerConfig) => this.mcpServers.set(name, config),
    registerCommand: (name: string, command: Omit<RegisteredCommand, "name" | "sourceInfo">) =>
      this.#commands.set(name, command),
    registerMessageRenderer: (type: string, renderer: MessageRenderer<unknown>) => this.#renderers.set(type, renderer),
    sendMessage: (message: SentMessage, options?: SendOptions) => this.#take(message, options),
    sendUserMessage: (text: string) => void this.#prompt(text, "extension"),
    exec: (command: string, args: string[]) =>
      promisify(execFile)(command, args).then(
        (output) => ({ ...output, code: 0, killed: false }),
        () => ({ stdout: "", stderr: "", code: 1, killed: false }),
      ),
    getAllTools: () =>
      this.serverInstructions === undefined
        ? []
        : [
            { name: "read" },
            {
              name: "mcp__estafette__any",
              namespace: { name: "mcp__estafette", instructions: this.serverInstructions },
            },
          ],
  } as unknown as ExtensionAPI;

  readonly #context = {
    isIdle: () => this.#state === "idle",
    sessionManager: {
      getEntries: () => this.kept.map((message) => ({ type: "custom_message", ...message })),
    },
    ui: {
      notify: (text: string, level?: string) => {
        this.notices.push({ text, level });
        this.#changes.emit("change");
      },
    },
  } as unknown as ExtensionCommandContext;

  /** Fires one of pi's events at the extension and gives the last answer. */
  async fire(name: string, event: object = {}): Promise<unknown> {
    let answer: unknown;
    for (const handler of this.#handlers.get(name) ?? []) {
      answer = (await handler({ type: name, ...event }, this.#context)) ?? answer;
    }
    return answer;
  }

  /** Lets go of every extension, as a reload does before it loads them afresh. */
  unload(): void {
    this.#handlers.clear();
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

  /** Starts a turn as a person's prompt does. */
  startTurn(prompt: string): void {
    if (this.#settling) {
      this.#putOff.push(() => this.#prompt(prompt, "interactive"));
      return;
    }
    this.#state = "running";
    this.#request([prompt]);
  }

  /** Ends the running tool calls, after which pi asks the model again. */
  async finishTools(): Promise<void> {
    await this.#endTurn("completed");
    this.#request(this.#steering.splice(0, 1).map(textOf));
  }

  /** Ends the model's last answer, after which pi settles unless it was asked to go on. */
  async finishAnswer(): Promise<void> {
    const goesOn = await this.#endTurn("completed");
    if (goesOn || this.#steering.length > 0) this.#request(this.#steering.splice(0, 1).map(textOf));
    else await this.settle(false);
  }

  /** Interrupts the turn as the Escape key does. */
  async escape(): Promise<void> {
    this.#steering = [];
    await this.#endTurn("aborted");
    await this.settle(true);
  }

  /** Ends the turn with an error of the model, after which pi settles. */
  async failAnswer(): Promise<void> {
    await this.#endTurn("error");
    await this.settle(false);
  }

  /** Ends the turn with an error of the model, after which pi asks once more. */
  async retryAnswer(): Promise<void> {
    await this.#endTurn("error");
    this.#request([]);
  }

  /** Ends the run without a further turn's end, and once every extension took the end, starts one after another the runs put off meanwhile, of which one that is refused takes those behind it along. */
  async settle(aborted: boolean): Promise<void> {
    const endsAround = this.#endsUnderWay;
    this.#endsUnderWay += 1;
    this.#state = "idle";
    this.#settling = true;
    await this.fire("agent_settled", { aborted } satisfies Partial<AgentSettledEvent>);
    this.#settling = false;
    this.#changes.emit("change");
    try {
      for (const start of this.#putOff.splice(0)) {
        await start();
        await this.until("the end of a run put off", () => this.#state === "idle" && this.#endsUnderWay === endsAround + 1);
      }
    } catch (refusal) {
      if (refusal !== REFUSED_WHILE_COMPACTING) throw refusal;
    }
    this.#endsUnderWay = endsAround;
    this.#changes.emit("change");
  }

  /** Begins or ends a compaction outside a run. */
  compact(under: boolean): void {
    this.#state = under ? "compacting" : "idle";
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
    const signal = AbortSignal.timeout(EVENT_WITHIN_MS);
    while (!holds()) {
      await once(this.#changes, "change", { signal }).catch(() => {
        throw new Error(`not within ${EVENT_WITHIN_MS} ms: ${description}`);
      });
    }
  }

  async #prompt(text: string, source: InputEvent["source"]): Promise<void> {
    if (this.#settling) {
      this.#putOff.push(() => this.#prompt(text, source));
      return;
    }
    if (this.#state === "compacting") throw REFUSED_WHILE_COMPACTING;
    const answer = (await this.fire("input", { text, source } satisfies Partial<InputEvent>)) as InputEventResult | undefined;
    if (answer?.action !== "handled") this.startTurn(text);
  }

  #take(message: SentMessage, options: SendOptions): void {
    if (this.#state === "running" && options?.triggerTurn !== false) {
      this.#steering.push(message);
      return;
    }
    if (!options?.triggerTurn) this.#keep(message);
    else if (this.#settling) this.#putOff.push(() => this.#take(message, options));
    else void this.#startRunWith(message);
  }

  async #startRunWith(message: SentMessage): Promise<void> {
    this.#state = "running";
    const systemPromptOptions = { sections: {} };
    await this.fire("before_agent_start", { messageType: "custom", message, systemPromptOptions });
    const runStarts = !this.losesTheNext;
    this.#keep(message);
    if (runStarts) this.#request([]);
    else {
      this.#state = "idle";
      this.#changes.emit("change");
    }
  }

  async #endTurn(outcome: TurnEndEvent["outcome"]): Promise<boolean> {
    const entries = this.entriesOfAnotherExtension.map((message) => ({ ...message, type: "custom_message" as const }));
    const event = { outcome, entries, continue: false } satisfies Partial<TurnEndEvent>;
    const answer = (await this.fire("turn_end", event)) as TurnEndEventResult | undefined;
    for (const draft of answer?.entries ?? entries) if (isMessage(draft)) this.#keep(draft);
    return answer?.continue ?? false;
  }

  #keep({ customType, content, display, details }: SentMessage): void {
    if (this.losesTheNext) {
      this.losesTheNext = false;
      return;
    }
    this.kept.push({ customType, content, display, details });
    this.#changes.emit("change");
  }

  #request(added: string[]): void {
    this.requests.push([...this.kept.map(textOf), ...added]);
    this.#changes.emit("change");
  }
}

/** The text of a kept message. */
export function textOf(message: SentMessage): string {
  return typeof message.content === "string" ? message.content : "";
}

function isMessage(draft: SessionBoundaryDraft): draft is Extract<SessionBoundaryDraft, { type: "custom_message" }> {
  return draft.type === "custom_message";
}
