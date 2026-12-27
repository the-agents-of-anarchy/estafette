import { execFile } from "node:child_process";
import { readdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { promisify } from "node:util";

import type { Machine } from "./machine.ts";

const SYSTEM_TEMPORARY_DIRECTORY = "/tmp";
const SOCKET_NAME = /^(\d+)\.sock$/;
const SERVER_COMMAND = /(^|\/)estafette mcp( |$)/;
const COMMAND_PS_COULD_NOT_READ = /^\(.*\)$/;
const LISTED_PROCESS = /^\s*(\d+)\s+(\d+)\s+(.*)$/;
const PARENT_FIELD_AFTER_NAME = 1;
const ERRORS_OF_AN_ENDED_PROCESS = ["ENOENT", "ESRCH"];

interface Process {
  readonly parent: number;
  readonly command: string;
}

/** What the system says of process ids: each one's process, or that none has it; an id it says nothing of is left out. */
type Answers = ReadonlyMap<number, Process | "ended">;

/** One `estafette mcp` that this pi started, and the socket its messages come from. */
export interface Server {
  readonly pid: number;
  readonly socket: string;
}

/** What one look shows of the servers among the children of this process; a server it could not see is in neither list. */
export interface Sight {
  readonly running: readonly Server[];
  readonly ended: readonly number[];
}

/** Looks for the servers by the sockets in estafette's runtime directory, and for those known before by their process ids alone. */
export async function lookForServers(
  { environment, processTree }: Pick<Machine, "environment" | "processTree">,
  known: Iterable<number>,
): Promise<Sight> {
  const directory = runtimeDirectory(environment);
  const pids = [...new Set([...(await pidsWithASocket(directory)), ...known])];
  if (pids.length === 0) return { running: [], ended: [] };
  const answers = processTree === undefined ? await askPs(environment, pids) : await readTree(processTree, pids);
  const pidsThat = (are: "running" | "ended") => pids.filter((pid) => stateOfServer(answers.get(pid)) === are);
  return {
    running: pidsThat("running").map((pid) => ({ pid, socket: join(directory, `${pid}.sock`) })),
    ended: pidsThat("ended"),
  };
}

/** Tells from what the system says of an id whether a server of this pi has it, or nothing where that cannot be told. */
function stateOfServer(answer: Process | "ended" | undefined): "running" | "ended" | undefined {
  if (answer === undefined || answer === "ended") return answer;
  if (answer.parent !== process.pid) return "ended";
  if (COMMAND_PS_COULD_NOT_READ.test(answer.command)) return undefined;
  return SERVER_COMMAND.test(answer.command) ? "running" : "ended";
}

/** Names the directory of the sockets, by spec 3.3. */
function runtimeDirectory({ XDG_RUNTIME_DIR, TMPDIR }: Machine["environment"]): string {
  return join(XDG_RUNTIME_DIR || TMPDIR || SYSTEM_TEMPORARY_DIRECTORY, `estafette-${process.getuid?.()}`);
}

/** Reads which process ids have a socket, giving none while the directory does not exist or cannot be read. */
async function pidsWithASocket(directory: string): Promise<number[]> {
  const names = await readdir(directory).catch(() => []);
  return names.flatMap((name) => SOCKET_NAME.exec(name)?.[1] ?? []).map(Number);
}

/** Reads processes from a tree such as Linux's `/proc`. */
async function readTree(tree: string, pids: readonly number[]): Promise<Answers> {
  const read = async (pid: number): Promise<Process | "ended" | undefined> => {
    try {
      const [status, command] = await Promise.all([
        readFile(`${tree}/${pid}/stat`, "utf8"),
        readFile(`${tree}/${pid}/cmdline`, "utf8"),
      ]);
      const afterName = status.slice(status.lastIndexOf(")") + 1).trim().split(" ");
      return { parent: Number(afterName[PARENT_FIELD_AFTER_NAME]), command: command.replaceAll("\0", " ") };
    } catch (failure) {
      return ERRORS_OF_AN_ENDED_PROCESS.includes((failure as NodeJS.ErrnoException).code ?? "") ? "ended" : undefined;
    }
  };
  const answers = await Promise.all(pids.map(async (pid) => [pid, await read(pid)] as const));
  return new Map(answers.flatMap(([pid, answer]) => (answer === undefined ? [] : [[pid, answer]])));
}

/** Asks `ps` for processes and for this one too, without which its list is no answer, as with a line that cannot be read. */
async function askPs(environment: Machine["environment"], pids: readonly number[]): Promise<Answers> {
  const lines = (await listingOfPs(environment, [process.pid, ...pids])).split("\n").filter((line) => line !== "");
  const listed = new Map<number | undefined, Process>(lines.map(processOf));
  if (listed.has(undefined) || !listed.has(process.pid)) return new Map();
  return new Map(pids.map((pid) => [pid, listed.get(pid) ?? "ended"]));
}

/** Runs `ps`, giving no list where it cannot be started or fails. */
async function listingOfPs(environment: Machine["environment"], pids: readonly number[]): Promise<string> {
  try {
    const parameters = ["-o", "pid=,ppid=,args=", "-p", pids.join(",")];
    return (await promisify(execFile)("ps", parameters, { env: environment })).stdout;
  } catch {
    return "";
  }
}

/** Reads one line of `ps` as a process id and its process, giving no id for a line that is none. */
function processOf(line: string): [number | undefined, Process] {
  const [, pid, parent, command = ""] = LISTED_PROCESS.exec(line) ?? [];
  return [pid === undefined ? undefined : Number(pid), { parent: Number(parent), command }];
}
