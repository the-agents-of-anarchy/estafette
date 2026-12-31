import { type ChildProcess, spawn, type SpawnOptions } from "node:child_process";
import { EventEmitter } from "node:events";
import { createInterface } from "node:readline";

import { commandLineOf, endProcess, killProcess, seenAtAnEvent } from "./bounded.ts";

const RECORDS_CHANGED = "change";

export type JsonRecord = Record<string, unknown>;

/** A running program that takes and gives one JSON object a line, whose every wait has one bound. */
export class JsonLines {
  readonly records: JsonRecord[] = [];
  readonly #process: ChildProcess;
  readonly #milliseconds: number;
  readonly #output = new EventEmitter();
  #isOutputOver = false;
  #endOfWhatAKillLeft = async (): Promise<void> => {};

  constructor(milliseconds: number, [program, ...parameters]: readonly [string, ...string[]], options: Pick<SpawnOptions, "env" | "cwd"> & { errors: "ignore" | "inherit" }) {
    const { errors, ...rest } = options;
    this.#milliseconds = milliseconds;
    this.#process = spawn(program, parameters, { ...rest, stdio: ["pipe", "pipe", errors] });
    this.#process.stdin!.on("error", () => this.#output.emit(RECORDS_CHANGED));
    createInterface({ input: this.#process.stdout! })
      .on("line", (line) => {
        this.records.push(JSON.parse(line));
        this.#output.emit(RECORDS_CHANGED);
      })
      .on("close", () => {
        this.#isOutputOver = true;
        this.#output.emit(RECORDS_CHANGED);
      });
  }

  /** The process id of the program, or nothing where it could not be started. */
  get pid(): number | undefined {
    return this.#process.pid;
  }

  /** Gives the program one object as a line of its input. */
  write(record: JsonRecord): void {
    this.#process.stdin!.write(`${JSON.stringify(record)}\n`);
  }

  /** Waits for a record from a place in the order on and gives its place, and fails naming what it waited for. */
  next(description: string, from: number, holds: (record: JsonRecord) => boolean): Promise<number> {
    return seenAtAnEvent(this.#milliseconds, description, this.#output, RECORDS_CHANGED, () => {
      const place = this.records.findIndex((record, index) => index >= from && holds(record));
      if (place >= 0) return place;
      if (this.#isOutputOver) throw new Error(`${commandLineOf(this.#process)} ended before this: ${description}`);
      return undefined;
    });
  }

  /** Ends the program by closing its input, with each program that it had started, those among them that a kill of it left behind. */
  async end(): Promise<void> {
    await endProcess(this.#process, this.#milliseconds);
    await this.#endOfWhatAKillLeft();
  }

  /** Kills the program as a crash does, leaving it no time to end anything. */
  async kill(): Promise<void> {
    this.#endOfWhatAKillLeft = await killProcess(this.#process, this.#milliseconds);
  }
}
