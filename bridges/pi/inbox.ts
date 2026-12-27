import { connect } from "node:net";

const LINE_END = "\n";
const CLOSED_BY_SERVER = "the server closed the connection";

/** One message as an inbox socket gives it, by spec 3.11. */
export interface Frame {
  readonly seq: number;
  readonly id: string;
  readonly from: string;
  readonly body: string;
  readonly sent_at: number;
}

/** What following an inbox socket gives. */
export interface InboxEvents {
  readonly frame: (frame: Frame) => void;
  readonly unreadable: () => void;
  readonly closed: (cause: string) => void;
}

/** Connects to an inbox socket and gives each frame past a number, in order, until `closed` or the signal ends it; settles once connected or closed. */
export function followInbox(socket: string, since: number, events: InboxEvents, signal: AbortSignal): Promise<void> {
  return new Promise((settled) => {
    const connection = connect({ path: socket, signal });
    let unread = "";
    let cause = CLOSED_BY_SERVER;
    connection.setEncoding("utf8");
    connection.on("connect", () => {
      connection.write(JSON.stringify({ since }) + LINE_END);
      settled();
    });
    connection.on("data", (text: string) => {
      const lines = (unread + text).split(LINE_END);
      unread = lines.pop() ?? "";
      for (const frame of lines.map(frameOf)) {
        if (frame === undefined) events.unreadable();
        else events.frame(frame);
      }
    });
    connection.on("error", (error) => {
      cause = error.message;
    });
    connection.on("close", () => {
      events.closed(cause);
      settled();
    });
  });
}

/** Reads one line as a frame, giving nothing for a line that is none. */
function frameOf(line: string): Frame | undefined {
  try {
    const frame = JSON.parse(line) as Frame;
    const texts = [frame.id, frame.from, frame.body].every((field) => typeof field === "string");
    const isDate = Number.isInteger(frame.sent_at) && !Number.isNaN(new Date(frame.sent_at).getTime());
    return texts && Number.isSafeInteger(frame.seq) && isDate ? frame : undefined;
  } catch {
    return undefined;
  }
}
