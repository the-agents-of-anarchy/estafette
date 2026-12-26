import { execFile } from "node:child_process";
import { readdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { promisify } from "node:util";

import type { Machine } from "./machine.ts";

const SYSTEM_TEMPORARY_DIRECTORY = "/tmp";
const SOCKET_NAME = /^(\d+)\.sock$/;
const SERVER_COMMAND = /(^|\/)estafette mcp( |$)/;
const LISTED_PROCESS = /^\s*(\d+)\s+(\d+)\s+(.*)$/;
const PARENT_FIELD_AFTER_NAME = 1;

interface Process {
  readonly pid: number;
  readonly parent: number;
  readonly command: string;
}

/** One `estafette mcp` that this pi started, and the socket its messages come from. */
export interface Server {
  readonly pid: number;
  readonly socket: string;
}

/** Finds the servers among the children of this process, by the sockets in estafette's runtime directory. */
export async function findServers(environment: Machine["environment"]): Promise<Server[]> {
  const directory = runtimeDirectory(environment);
  const pids = await pidsWithASocket(directory);
  if (pids.length === 0) return [];
  const processes = process.platform === "linux" ? await processesOfProc(pids) : await processesOfPs(pids);
  return processes
    .filter(({ parent, command }) => parent === process.pid && SERVER_COMMAND.test(command))
    .map(({ pid }) => ({ pid, socket: join(directory, `${pid}.sock`) }));
}

/** Names the directory of the sockets, by spec 3.3. */
function runtimeDirectory({ XDG_RUNTIME_DIR, TMPDIR }: Machine["environment"]): string {
  return join(XDG_RUNTIME_DIR || TMPDIR || SYSTEM_TEMPORARY_DIRECTORY, `estafette-${process.getuid?.()}`);
}

/** Reads which process ids have a socket, giving none while the directory does not exist. */
async function pidsWithASocket(directory: string): Promise<number[]> {
  const names = await readdir(directory).catch(() => []);
  return names.flatMap((name) => SOCKET_NAME.exec(name)?.[1] ?? []).map(Number);
}

/** Reads processes from Linux's `/proc`, leaving out those that ended. */
async function processesOfProc(pids: number[]): Promise<Process[]> {
  const read = async (pid: number): Promise<Process[]> => {
    const [status, command] = await Promise.all([
      readFile(`/proc/${pid}/stat`, "utf8"),
      readFile(`/proc/${pid}/cmdline`, "utf8"),
    ]);
    const afterName = status.slice(status.lastIndexOf(")") + 1).trim().split(" ");
    return [{ pid, parent: Number(afterName[PARENT_FIELD_AFTER_NAME]), command: command.replaceAll("\0", " ") }];
  };
  return (await Promise.all(pids.map((pid) => read(pid).catch(() => [])))).flat();
}

/** Asks `ps` for processes, which leaves out those that ended and fails when none is left. */
async function processesOfPs(pids: number[]): Promise<Process[]> {
  const listing = await promisify(execFile)("ps", ["-o", "pid=,ppid=,args=", "-p", pids.join(",")]).catch(
    (failure: { stdout?: string }) => ({ stdout: failure.stdout ?? "" }),
  );
  return listing.stdout.split("\n").flatMap((line) => {
    const [, pid, parent, command] = LISTED_PROCESS.exec(line) ?? [];
    return command === undefined ? [] : [{ pid: Number(pid), parent: Number(parent), command }];
  });
}
