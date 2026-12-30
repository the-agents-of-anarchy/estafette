import type { LeftBySessions } from "./kept-member.ts";

/** What the extension takes from the machine it runs on. */
export interface Machine {
  readonly piVersion: string;
  readonly pid: number;
  readonly uid: number | undefined;
  readonly environment: Readonly<Record<string, string | undefined>>;
  /** Where the system shows each process as files, by its id, or nothing where `ps` tells of them. */
  readonly processTree: string | undefined;
  /** What sessions leave to those that replace them in this process. */
  readonly leftBySessions: LeftBySessions;
  /** Gives a mark that no session was given before, of 1 to 128 characters from `!` to `~`, by which a session knows its own server. */
  newSessionMark(): string;
  /** Gives a time in milliseconds that only grows. */
  now(): number;
  pause(milliseconds: number): Promise<void>;
  /** Tells whether a file stands at a path, through links. */
  isFile(path: string): boolean;
  /** Gives a signal that aborts once a time has passed. */
  giveUpAfter(milliseconds: number): AbortSignal;
  /** Repeats an act, never beside itself, until the returned function is called. */
  every(milliseconds: number, act: () => Promise<void>): () => void;
}
