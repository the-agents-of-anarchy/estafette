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

type SessionRecord = Pick<SessionManager, "getEntries" | "getSessionId" | "getSessionFile">;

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

  /** Gives the name a session starts with: the one left to it, which is its own from then on, or else its own. */
  take(session: SessionRecord): string | undefined {
    const left = this.#left.get(session.getSessionFile());
    this.#left.delete(session.getSessionFile());
    if (left === undefined) return nameOf(session);
    this.#append(left, session);
    return left;
  }

  /** Leaves the name of a session that ends to the new one or the fork that takes its place, since pi saves no session without a message and loads the extension anew for the next. */
  leave({ reason, targetSessionFile }: Pick<SessionShutdownEvent, "reason" | "targetSessionFile">, session: SessionRecord): void {
    const name = nameOf(session);
    if (name !== undefined && (reason === "new" || reason === "fork")) this.#left.set(targetSessionFile, name);
  }

  /** Keeps the name that a call of `join` asked for, if the answer says that it joined: the card's name, where the others may know the session by another. */
  keep({ input, content }: Pick<ToolResultEvent, "input" | "content">, session: SessionRecord): void {
    if (saysJoined(content)) this.#append(input["name"] as string, session);
  }

  /** Writes the name into pi's file of the session. */
  #append(name: string, session: SessionRecord): void {
    this.#pi.appendEntry(NAME_TYPE, { name, session: session.getSessionId() } satisfies NameEntry["data"]);
  }
}

/** Reads the last name the session itself has joined under, not one of a session it was forked from. */
function nameOf(session: SessionRecord): string | undefined {
  const id = session.getSessionId();
  return session.getEntries().filter(isName).findLast(({ data }) => data.session === id)?.data.name;
}

/** Tells whether an answer of `join` says that the session joined, which a refusal and a text that is no answer do not. */
function saysJoined([answer]: ToolResultEvent["content"]): boolean {
  try {
    return (JSON.parse(answer?.type === "text" ? answer.text : "") as { joined?: string }).joined !== undefined;
  } catch {
    return false;
  }
}

/** Tells whether an entry of the session is a kept name. */
function isName(entry: SessionEntry): entry is NameEntry {
  return entry.type === "custom" && entry.customType === NAME_TYPE;
}
