import type {
  CustomEntry,
  ExtensionAPI,
  SessionEntry,
  SessionManager,
  SessionShutdownEvent,
  ToolResultEvent,
} from "@earendil-works/pi-coding-agent";

const NAME_TYPE = "estafette-name";

/** A name with the id of the session that has it, since pi copies a session's entries into one that is forked from it. */
interface NameEntry extends CustomEntry {
  readonly data: { readonly name: string; readonly session: string };
}

type Session = Pick<SessionManager, "getEntries" | "getSessionId" | "getSessionFile">;

/** The names left by sessions that a running pi replaces, each under the file of the session that takes its place, or under none where pi keeps no files. */
export type LeftNames = Map<string | undefined, string>;

/** Keeps the name a session has joined under in pi's own file of that session, which the model never sees. */
export class KeptName {
  readonly #pi: Pick<ExtensionAPI, "appendEntry">;
  readonly #left: LeftNames;

  constructor(pi: Pick<ExtensionAPI, "appendEntry">, left: LeftNames) {
    this.#pi = pi;
    this.#left = left;
  }

  /** Gives the name a session starts with: its own, or else the one left to it, which is its own from then on. */
  take(session: Session): string | undefined {
    const left = this.#left.get(session.getSessionFile());
    this.#left.delete(session.getSessionFile());
    const own = nameOf(session);
    if (own === undefined && left !== undefined) this.#append(left, session);
    return own ?? left;
  }

  /** Leaves the name of a session that ends to the new one or the fork that takes its place, since pi saves no session without a message and loads the extension anew for the next. */
  leave({ reason, targetSessionFile }: Pick<SessionShutdownEvent, "reason" | "targetSessionFile">, session: Session): void {
    const name = nameOf(session);
    if (name !== undefined && (reason === "new" || reason === "fork")) this.#left.set(targetSessionFile, name);
  }

  /** Keeps the name that an answer of `join` gives, if it gives one. */
  keep(answer: Pick<ToolResultEvent, "content" | "isError">, session: Session): void {
    const name = answer.isError ? undefined : nameIn(answer.content);
    if (name !== undefined) this.#append(name, session);
  }

  #append(name: string, session: Session): void {
    this.#pi.appendEntry(NAME_TYPE, { name, session: session.getSessionId() } satisfies NameEntry["data"]);
  }
}

/** Reads the last name the session itself has joined under, not one of a session it was forked from. */
function nameOf(session: Session): string | undefined {
  const id = session.getSessionId();
  return session.getEntries().filter(isName).findLast(({ data }) => data.session === id)?.data.name;
}

/** Reads the name in an answer of `join`, giving nothing for a text that is none. */
function nameIn([answer]: ToolResultEvent["content"]): string | undefined {
  try {
    const { joined } = JSON.parse(answer?.type === "text" ? answer.text : "") as { joined?: unknown };
    return typeof joined === "string" ? joined : undefined;
  } catch {
    return undefined;
  }
}

function isName(entry: SessionEntry): entry is NameEntry {
  return entry.type === "custom" && entry.customType === NAME_TYPE;
}
