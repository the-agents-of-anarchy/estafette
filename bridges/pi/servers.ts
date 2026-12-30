import { lstat, readdir, readFile } from "node:fs/promises";
import { join } from "node:path";

import type { Machine } from "./machine.ts";
import { runWithoutKey } from "./run-without-key.ts";

const SYSTEM_TEMPORARY_DIRECTORY = "/tmp";
const SOCKET_NAME = /^(\d+)\.sock$/;
const SERVER_COMMAND = /(^|\/)estafette mcp( |$)/;
const COMMAND_PS_COULD_NOT_READ = /^\(.*\)$/;
const LISTED_PROCESS = /^\s*(\d+)\s+(\d+)\s+(.*)\n$/;
const EXIT_WHERE_NONE_IS_LISTED = 1;
const PARENT_FIELD_AFTER_NAME = 1;
const ANSWERS_WITHIN_MS = 5_000;
const NO_ANSWER = `the system gave no answer within ${ANSWERS_WITHIN_MS / 1_000} seconds`;
const ERRORS_OF_AN_ENDED_PROCESS = ["ENOENT", "ESRCH"];

interface Process {
  readonly parent: number;
  readonly command: string;
}

/** How a program failed that was started. */
type Failure = Error & { readonly code?: number | string; readonly stdout?: string; readonly stderr?: string };

/** What the system says of process ids: each one's process, or that none has it; an id it says nothing of is left out. */
type Answers = ReadonlyMap<number, Process | "ended">;

/** The sockets in the runtime directory: by the process id each is named for, which made it, the mark of its file, which no file has that had the name before or takes it later. */
type Sockets = ReadonlyMap<number, string>;

/** What earlier looks leave to the next: the servers known by then, and the sockets that were found to be of no server of this session and are not asked about. */
export interface SeenBefore {
  readonly known: Iterable<number>;
  readonly ofStrangers: Sockets;
}

/** What looking for servers takes from the machine. */
export type MachineOfServers = Pick<Machine, "pid" | "uid" | "environment" | "processTree" | "giveUpAfter">;

/** One `estafette mcp` that this pi started, and the socket its messages come from, with the mark of that file while it stands. */
export interface Server {
  readonly pid: number;
  readonly socket: string;
  readonly file: string | undefined;
}

/** What one look shows of the servers among the children of this process, and why it could not see all; a server it could not see is in neither list. */
export interface Sight {
  readonly running: readonly Server[];
  readonly ended: readonly number[];
  readonly unseen: string | undefined;
  readonly ofStrangers: Sockets;
}

/** Looks for the servers within a bounded time, by the sockets in estafette's runtime directory less those of strangers, and for those known before by their process ids alone. */
export async function lookForServers(machine: MachineOfServers, before: SeenBefore): Promise<Sight> {
  const patience = machine.giveUpAfter(ANSWERS_WITHIN_MS);
  const noAnswer = new Promise<never>((_, giveUp) => {
    patience.addEventListener("abort", () => giveUp(new Error(NO_ANSWER)));
  });
  try {
    return await Promise.race([noAnswer, sightOf(machine, before, patience)]);
  } catch (failure) {
    return { running: [], ended: [], unseen: (failure as Error).message, ofStrangers: before.ofStrangers };
  }
}

/** Takes one look, failing where the system tells nothing. */
async function sightOf(machine: MachineOfServers, before: SeenBefore, patience: AbortSignal): Promise<Sight> {
  const directory = runtimeDirectory(machine);
  const sockets = await socketsIn(directory);
  const isOfAKnownStranger = ([pid, mark]: readonly [number, string]) => before.ofStrangers.get(pid) === mark;
  const toJudge = [...sockets].filter((socket) => !isOfAKnownStranger(socket)).map(([pid]) => pid);
  const pids = [...new Set([...toJudge, ...before.known])];
  const answers = machine.processTree === undefined ? await askPs(machine, pids, patience) : await readTree(machine.processTree, pids);
  const pidsThat = (are: "running" | "ended" | undefined) => pids.filter((pid) => stateOfServer(answers.get(pid), machine.pid) === are);
  const [unseen] = pidsThat(undefined);
  return {
    running: pidsThat("running").map((pid) => ({ pid, socket: join(directory, `${pid}.sock`), file: sockets.get(pid) })),
    ended: pidsThat("ended"),
    unseen: unseen === undefined ? undefined : `the system does not tell what process ${unseen} is`,
    ofStrangers: new Map([...sockets].filter((socket) => isOfAKnownStranger(socket) || isStranger(answers.get(socket[0]), machine.pid))),
  };
}

/** Tells whether the process that made a socket has ended or is no child of the pi with that id, which holds as the system answers now: a debugger that lets go gives a process its parent back. */
function isStranger(answer: Process | "ended" | undefined, piPid: number): boolean {
  return answer === "ended" || (answer !== undefined && answer.parent !== piPid);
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

/** Reads which sockets there are, giving none while the directory does not exist. */
async function socketsIn(directory: string): Promise<Sockets> {
  const names = (await unlessMissing(readdir(directory))) ?? [];
  const sockets = await Promise.all(
    names.map(async (name): Promise<[number, string][]> => {
      const pid = SOCKET_NAME.exec(name)?.[1];
      const file = pid === undefined ? undefined : await unlessMissing(lstat(join(directory, name), { bigint: true }));
      return file === undefined ? [] : [[Number(pid), `${file.dev} ${file.ino} ${file.ctimeNs}`]];
    }),
  );
  return new Map(sockets.flat());
}

/** Gives what is read, or nothing where what was to be read does not exist. */
function unlessMissing<Read>(reading: Promise<Read>): Promise<Read | undefined> {
  return reading.catch((failure: NodeJS.ErrnoException) => {
    if (failure.code === "ENOENT") return undefined;
    throw failure;
  });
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

/** Asks `ps` for each process by itself, since for two at once it reads every one there is. */
async function askPs(machine: MachineOfServers, pids: readonly number[], patience: AbortSignal): Promise<Answers> {
  return new Map(await Promise.all(pids.map(async (pid) => [pid, await askPsForOne(machine, pid, patience)] as const)));
}

/** Asks `ps` for one process, taking it for ended where `ps` lists nothing and still lists pi's own, since it ends the same way where it fails. */
async function askPsForOne({ pid: piPid, environment }: MachineOfServers, pid: number, patience: AbortSignal): Promise<Process | "ended"> {
  try {
    return await listedByPs(pid, environment, patience);
  } catch (failure) {
    const { code, stdout } = failure as Failure;
    if (code !== EXIT_WHERE_NONE_IS_LISTED || stdout !== "") throw inWords(failure as Failure);
    await listedByPs(piPid, environment, patience).catch((failure: Failure) => {
      throw inWords(failure);
    });
    return "ended";
  }
}

/** Has `ps` list one process, failing where it lists none or what cannot be read. */
async function listedByPs(pid: number, environment: Machine["environment"], patience: AbortSignal): Promise<Process> {
  const listing = await runWithoutKey("ps", ["-o", "pid=,ppid=,args=", "-p", String(pid)], environment, patience);
  const [, listedPid, parent, command = ""] = LISTED_PROCESS.exec(listing) ?? [];
  if (Number(listedPid) !== pid) throw new Error("`ps` gave no list that can be read");
  return { parent: Number(parent), command };
}

/** Gives a failure in the words the program itself wrote, where it wrote any. */
function inWords({ stderr, message }: Failure): Error {
  return new Error(stderr?.trim() || message.trim());
}
