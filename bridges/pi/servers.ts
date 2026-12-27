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
const ANSWERS_WITHIN_MS = 5_000;
const NO_ANSWER = `the system gave no answer within ${ANSWERS_WITHIN_MS / 1_000} seconds`;
const ERRORS_OF_AN_ENDED_PROCESS = ["ENOENT", "ESRCH"];

interface Process {
  readonly parent: number;
  readonly command: string;
}

/** What the system says of process ids: each one's process, or that none has it; an id it says nothing of is left out. */
type Answers = ReadonlyMap<number, Process | "ended">;

/** What looking for servers takes from the machine. */
export type MachineOfServers = Pick<Machine, "pid" | "uid" | "environment" | "processTree" | "giveUpAfter">;

/** One `estafette mcp` that this pi started, and the socket its messages come from. */
export interface Server {
  readonly pid: number;
  readonly socket: string;
}

/** What one look shows of the servers among the children of this process, and why it could not see all; a server it could not see is in neither list. */
export interface Sight {
  readonly running: readonly Server[];
  readonly ended: readonly number[];
  readonly unseen: string | undefined;
}

/** Looks for the servers within a bounded time, by the sockets in estafette's runtime directory, and for those known before by their process ids alone. */
export async function lookForServers(machine: MachineOfServers, known: Iterable<number>): Promise<Sight> {
  const patience = machine.giveUpAfter(ANSWERS_WITHIN_MS);
  const noAnswer = new Promise<never>((_, giveUp) => {
    patience.addEventListener("abort", () => giveUp(new Error(NO_ANSWER)));
  });
  try {
    return await Promise.race([noAnswer, sightOf(machine, known, patience)]);
  } catch (failure) {
    return { running: [], ended: [], unseen: (failure as Error).message };
  }
}

/** Takes one look, failing where the system tells nothing. */
async function sightOf(machine: MachineOfServers, known: Iterable<number>, patience: AbortSignal): Promise<Sight> {
  const directory = runtimeDirectory(machine);
  const pids = [...new Set([...(await pidsWithASocket(directory)), ...known])];
  if (pids.length === 0) return { running: [], ended: [], unseen: undefined };
  const answers = machine.processTree === undefined ? await askPs(machine, pids, patience) : await readTree(machine.processTree, pids);
  const pidsThat = (are: "running" | "ended" | undefined) => pids.filter((pid) => stateOfServer(answers.get(pid), machine.pid) === are);
  const [unseen] = pidsThat(undefined);
  return {
    running: pidsThat("running").map((pid) => ({ pid, socket: join(directory, `${pid}.sock`) })),
    ended: pidsThat("ended"),
    unseen: unseen === undefined ? undefined : `the system does not tell what process ${unseen} is`,
  };
}

/** Tells from what the system says of an id whether a server of the pi with that id has it, or nothing where that cannot be told. */
function stateOfServer(answer: Process | "ended" | undefined, piPid: number): "running" | "ended" | undefined {
  if (answer === undefined || answer === "ended") return answer;
  if (answer.parent !== piPid) return "ended";
  if (COMMAND_PS_COULD_NOT_READ.test(answer.command)) return undefined;
  return SERVER_COMMAND.test(answer.command) ? "running" : "ended";
}

/** Names the directory of the sockets, by spec 3.3. */
function runtimeDirectory({ uid, environment: { XDG_RUNTIME_DIR, TMPDIR } }: MachineOfServers): string {
  return join(XDG_RUNTIME_DIR || TMPDIR || SYSTEM_TEMPORARY_DIRECTORY, `estafette-${uid}`);
}

/** Reads which process ids have a socket, giving none while the directory does not exist. */
async function pidsWithASocket(directory: string): Promise<number[]> {
  const names = await readdir(directory).catch((failure: NodeJS.ErrnoException) => {
    if (failure.code === "ENOENT") return [];
    throw failure;
  });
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
async function askPs({ pid: piPid, environment }: MachineOfServers, pids: readonly number[], patience: AbortSignal): Promise<Answers> {
  const parameters = ["-o", "pid=,ppid=,args=", "-p", [piPid, ...pids].join(",")];
  const { stdout } = await promisify(execFile)("ps", parameters, { env: environment, signal: patience, killSignal: "SIGKILL" }).catch(
    (failure: Error & { stderr?: string }) => {
      throw new Error(failure.stderr?.trim() || failure.message.trim());
    },
  );
  const lines = stdout.split("\n").filter((line) => line !== "");
  const listed = new Map<number | undefined, Process>(lines.map(processOf));
  if (listed.has(undefined) || !listed.has(piPid)) throw new Error("`ps` gave no list that can be read");
  return new Map(pids.map((pid) => [pid, listed.get(pid) ?? "ended"]));
}

/** Reads one line of `ps` as a process id and its process, giving no id for a line that is none. */
function processOf(line: string): [number | undefined, Process] {
  const [, pid, parent, command = ""] = LISTED_PROCESS.exec(line) ?? [];
  return [pid === undefined ? undefined : Number(pid), { parent: Number(parent), command }];
}
