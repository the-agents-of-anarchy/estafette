import assert from "node:assert/strict";
import { createServer, type Server, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";

import { OPENING } from "../message.ts";
import { Happening, nextEvent } from "./bounded.ts";
import { EVENT_WITHIN_MS } from "./real-pi.ts";

/** One request of pi to the model: each message as its role and text, and the declared tools' descriptions by their names. */
export interface ModelRequest {
  readonly messages: readonly { readonly role: string; readonly text: string }[];
  readonly tools: ReadonlyMap<string, string>;
}

/** Wants the newest message of another agent in a request to name, as the tool that answers it, one in the list of that request. */
export function assertNamesAListedTool({ messages, tools }: ModelRequest): void {
  const message = messages.findLast(({ text }) => text.startsWith(OPENING))?.text ?? "";
  const [, named = ""] = /\nReply with the `(\S+)` tool\.$/.exec(message) ?? [];
  assert.ok(tools.has(named), message);
}

/** Wants a request to tell the model what the server says of itself, and nothing of how messages come, as before the session has joined. */
export function assertTellsWhatTheServerSays({ messages }: ModelRequest): void {
  const system = messages.filter(({ role }) => role !== "user").map(({ text }) => text).join("\n");
  assert.match(system, /<estafette>\s*estafette carries text messages/);
  assert.doesNotMatch(system, /In this session/);
}

/** A request the model holds back, to be answered or refused when the test says so. */
export interface HeldRequest {
  /** Waits until pi asks for it, by the words that say what for. */
  asked(purpose: string): Promise<void>;
  answer(): void;
  refuse(): void;
}

/** The prompt whose answer the model begins and never ends. */
export const HELD_ANSWER = "begin an answer";
const TOOL_ORDER = /^call (\S+) (.*)$/;

/** Stands in for a model over OpenAI's chat completions: it calls the tool a person's prompt orders and else answers `noted`, to which one prompt alone sees no end. */
export class StandInModel {
  readonly requests: ModelRequest[] = [];
  readonly #server: Server;
  #hold: ((response: ServerResponse, answer: () => void) => void) | undefined;

  private constructor() {
    this.#server = createServer(async (request, response) => {
      let body = "";
      for await (const chunk of request.setEncoding("utf8")) body += chunk;
      const asked = requestOf(JSON.parse(body));
      this.requests.push(asked);
      const { role, text } = asked.messages.at(-1) ?? { role: "", text: "" };
      const [, name, parameters] = (role === "user" && TOOL_ORDER.exec(text)) || [];
      const delta =
        name === undefined
          ? { role: "assistant", content: "noted" }
          : { role: "assistant", tool_calls: [{ index: 0, id: `call_${this.requests.length}`, type: "function", function: { name, arguments: parameters } }] };
      const answer = () => {
        response.writeHead(200, { "content-type": "text/event-stream" });
        for (const choice of [{ delta, finish_reason: null }, { delta: {}, finish_reason: name === undefined ? "stop" : "tool_calls" }]) {
          const chunk = { id: "stand-in", object: "chat.completion.chunk", created: 0, model: "stand-in", choices: [{ index: 0, ...choice }] };
          response.write(`data: ${JSON.stringify(chunk)}\n\n`);
          if (role === "user" && text === HELD_ANSWER) return;
        }
        response.end("data: [DONE]\n\n");
      };
      const hold = this.#hold;
      this.#hold = undefined;
      if (hold === undefined) answer();
      else hold(response, answer);
    });
  }

  /** Starts the model on a free port of this machine. */
  static async started(): Promise<StandInModel> {
    const model = new StandInModel();
    model.#server.listen(0, "127.0.0.1");
    await nextEvent(EVENT_WITHIN_MS, "the model listens", model.#server, "listening");
    return model;
  }

  /** Holds the next request back. */
  holdNext(): HeldRequest {
    let held: { response: ServerResponse; answer: () => void } | undefined;
    const asked = new Happening();
    this.#hold = (response, answer) => {
      held = { response, answer };
      asked.happen();
    };
    return {
      asked: (purpose) => asked.within(EVENT_WITHIN_MS, `the model is asked for ${purpose}`),
      answer: () => held?.answer(),
      refuse: () => held?.response.writeHead(400).end('{"error":{"message":"refused by the test"}}'),
    };
  }

  /** pi's `models.json` that names this model alone. */
  get configuration(): object {
    const { port } = this.#server.address() as AddressInfo;
    const model = { id: "stand-in", contextWindow: 128_000, maxTokens: 1_000 };
    return {
      providers: {
        "stand-in": { baseUrl: `http://127.0.0.1:${port}/v1`, api: "openai-completions", apiKey: "none", models: [model] },
      },
    };
  }

  /** Ends the model. */
  end(): void {
    this.#server.closeAllConnections();
    this.#server.close();
  }
}

function requestOf(body: {
  messages: { role: string; content?: string | { text?: string }[] | null }[];
  tools?: { function: { name: string; description: string } }[];
}): ModelRequest {
  const textOf = (content: string | { text?: string }[] | null | undefined) =>
    typeof content === "string" ? content : (content ?? []).map(({ text }) => text ?? "").join("");
  return {
    messages: body.messages.map(({ role, content }) => ({ role, text: textOf(content) })),
    tools: new Map((body.tools ?? []).map((tool) => [tool.function.name, tool.function.description])),
  };
}
