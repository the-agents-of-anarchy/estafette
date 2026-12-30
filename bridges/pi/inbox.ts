import { connect } from "node:net";

import { type Whose, whoseOf } from "./whose.ts";

const LINE_END = "\n";
const CLOSED_BY_SERVER = "the server closed the connection";
const NO_ANSWER_IN_TIME = "the server did not say in time whose it is";

/** One message as an inbox socket gives it, by spec 3.11. */
export interface Message {
  readonly seq: number;
  readonly id: string;
  readonly from: string;
  readonly body: string;
  readonly sent_at: number;
}

/** A message with the name under which the server took it, which older servers do not say. */
export interface Frame extends Message {
  readonly to?: string | undefined;
}

/** What following an inbox socket gives. */
export interface InboxEvents {
  readonly whose: (whose: Whose) => void;
  readonly frame: (frame: Frame) => void;
  readonly unreadable: () => void;
  readonly closed: (cause: string) => void;
}

/** Asks an inbox socket whose the server is, which counts as no client that takes up messages, and fails with the cause where it does not say. */
export async function askWhose(socket: string, patience: AbortSignal): Promise<Whose> {
  let answer: Whose | undefined;
  const cause = await converse(socket, { whose: true }, (line) => (answer ??= whoseOf(line)), patience);
  if (answer === undefined) throw new Error(patience.aborted ? NO_ANSWER_IN_TIME : cause);
  return answer;
}

/** Connects to an inbox socket and gives whose the server is, at once and at each change, and each frame past a number, in order, until `closed` or the signal ends it; settles once the first line came, the connection closed or the patience is over. */
export function followInbox(socket: string, since: number, events: InboxEvents, signal: AbortSignal, patience: AbortSignal): Promise<void> {
  return new Promise((settled) => {
    const take = (line: unknown) => {
      const whose = whoseOf(line);
      if (whose !== undefined) events.whose(whose);
      else if (isFrame(line)) events.frame(line);
      else events.unreadable();
      settled();
    };
    patience.addEventListener("abort", () => settled());
    void converse(socket, { since, whose: true }, take, signal).then((cause) => {
      events.closed(cause);
      settled();
    });
  });
}

/** Opens an inbox socket with a first line and takes each line that it gives, one that cannot be read as nothing, and tells once it is closed why it is. */
function converse(socket: string, firstLine: object, take: (line: unknown) => void, signal: AbortSignal): Promise<string> {
  return new Promise((closed) => {
    const connection = connect({ path: socket, signal });
    let unread = "";
    let cause = CLOSED_BY_SERVER;
    connection.setEncoding("utf8");
    connection.on("connect", () => connection.write(JSON.stringify(firstLine) + LINE_END));
    connection.on("data", (text: string) => {
      const lines = (unread + text).split(LINE_END);
      unread = lines.pop() ?? "";
      for (const line of lines) take(parsed(line));
    });
    connection.on("error", (error) => {
      cause = error.message;
    });
    connection.on("close", () => closed(cause));
  });
}

/** Reads a line as JSON, giving nothing for a line that is none. */
function parsed(line: string): unknown {
  try {
    return JSON.parse(line);
  } catch {
    return undefined;
  }
}

/** Tells whether a line is a frame. */
function isFrame(line: unknown): line is Frame {
  const { seq, id, from, to, body, sent_at: sentAt } = (line ?? {}) as Readonly<Record<string, unknown>>;
  const isDate = typeof sentAt === "number" && Number.isInteger(sentAt) && !Number.isNaN(new Date(sentAt).getTime());
  const isAddress = to === undefined || typeof to === "string";
  return [id, from, body].every((field) => typeof field === "string") && isAddress && Number.isSafeInteger(seq) && isDate;
}
