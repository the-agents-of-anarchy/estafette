import assert from "node:assert/strict";
import { readdir, readFile } from "node:fs/promises";
import { basename, dirname } from "node:path";
import { test } from "node:test";

const THIS_FILE = basename(import.meta.filename);
const MAKES_A_WAIT_OF_ITS_OWN = /\bonce\(|new Promise\b|withResolvers|AbortSignal\.timeout|setTimeout|"node:child_process"|"node:timers|mkfifo|\bspawn\(|\bexecFile\(/;
const TAKES_A_FAILURE_FOR_SOMETHING = /\.catch\((?!undefinedAt\()|\.then\(.*, (?!unlessTimeRanOut\()\(|\bcatch\b.*\{|assert\.rejects\([^,]*\);/;
const GOES_ON_FROM_ITS_OWN_ACT = /\.send\(|get_state|"prompt"|^\s*await \w+\.askDoctor\(\);|^\s*void |\.catch\(|\(\) => undefined\)/;
const ASKS_THE_KEEPERS_DOCTOR_AGAIN_AND_AGAIN = /\buntil\(.*askDoctor\(/;
const DRIVES_THE_REAL_PI = /^real-pi.*\.test\.ts$/;
const COULD_START_A_PROGRAM =
  /^import (?!type\b).*\{$|^(?!import type |\} from ).*from "@earendil-works\/|child_process|node:cluster|(?<![A-Z_]\.)\bexec\b|\bregisterMcpServer\b|\b(execFile|execFileSync|execSync|execve|execCommand|getBuiltinModule|createRequire)\b|\b(spawn|spawnSync|fork|require|import)(\?\.)?\(|Bash(Tool|Operations)/;
const SOURCE = /\.[cm]?[jt]s$/;
const NOT_OF_THE_EXTENSION = /^(node_modules|tests)\//;

/** What a rule passes over: whole files, and lines that are each found once for every time they stand here, each with its reason. */
interface Exempt {
  readonly files: Readonly<Record<string, string>>;
  readonly lines: readonly (readonly [line: string, reason: string])[];
}

const MAY_WAIT: Exempt = {
  files: {
    [THIS_FILE]: "it names what it looks for",
    "bounded.ts": "it is the home of waits; what each starts is ended at its bound",
    "json-lines.ts": "it is the home of a program that speaks in lines, which its owner ends by endProcess or killProcess",
  },
  lines: [
    ['bounded.test.ts: import { spawn } from "node:child_process";', "for the next line"],
    [
      'bounded.test.ts: const child = spawn(program, parameters, { stdio: ["pipe", "pipe", "ignore"] });',
      "the endings themselves are under test there, so the line after it kills it after the test",
    ],
    ["bounded.test.ts: return new Promise(() => {});", "it is what a wait is to give up"],
    ['bounded.test.ts: { of: "carol", end: () => new Promise(() => {}) },', "it is what an ending is to give up"],
  ],
};

const MAY_TAKE_A_FAILURE: Exempt = {
  files: {
    [THIS_FILE]: "it names what it looks for",
    "bounded.ts": "it is the home of failures: a wait that ran out goes on, or is collected by its name",
  },
  lines: [
    ["stand-in-pi.ts: } catch (failure) {", "an extension's failure, which pi prints, and the end of every scene wants nothing printed"],
    ["stand-in-pi.ts: } catch (failure) {", "the failure of a run that was put off, printed as the one above"],
    ["stand-in-pi.ts: await this.#prepare(text).catch((failure) => this.#print(failure));", "the failure of a prompt, printed as the two above"],
  ],
};

const MAY_START: Exempt = {
  files: {},
  lines: [
    ['estafette.ts: import { type ExtensionAPI, VERSION } from "@earendil-works/pi-coding-agent";', "pi's version, which starts nothing"],
    ['screen.ts: import { Box, Text } from "@earendil-works/pi-tui";', "what draws a message, which starts nothing"],
    ['extension.ts: pi.registerMcpServer(SERVER_NAME, { command: program, args, env, exposure: "direct" });', "the server, which is to have the member's key"],
    ['run-without-key.ts: import { execFile } from "node:child_process";', "for the next line"],
    [
      'run-without-key.ts: const running = promisify(execFile)(program, args, { env: environment, signal: patience, killSignal: "SIGKILL" });',
      "every other program is started here, without the key",
    ],
  ],
};

/** Wants the lines that a pattern finds in the files of a directory, of the tests unless told otherwise, each behind its file, to be those that are exempt and no other, each as often as it stands there. */
async function wantOnlyExempt(
  pattern: RegExp,
  { files, lines }: Exempt,
  isSearched: (file: string) => boolean = (file) => file.endsWith(".ts"),
  directory: string = import.meta.dirname,
): Promise<void> {
  const searched = (await readdir(directory, { recursive: true })).filter((file) => isSearched(file) && !(file in files));
  const found = searched.map(async (file) => {
    const text = await readFile(`${directory}/${file}`, "utf8");
    return text.split("\n").filter((line) => pattern.test(line)).map((line) => `${file}: ${line.trim()}`);
  });
  assert.deepEqual((await Promise.all(found)).flat().sort(), lines.map(([line]) => line).sort());
}

test("no wait, process or pipe is made beside bounded.ts and json-lines.ts, which bound, name and end each", async () => {
  await wantOnlyExempt(MAKES_A_WAIT_OF_ITS_OWN, MAY_WAIT);
});

test("no failure is taken for an answer that was expected, since it may be that of a wait that ran out", async () => {
  await wantOnlyExempt(TAKES_A_FAILURE_FOR_SOMETHING, MAY_TAKE_A_FAILURE);
});

test("a test of the real pi sends and prompts through the helpers of real-pi.ts alone, which wait for the event that shows it was dealt with", async () => {
  await wantOnlyExempt(GOES_ON_FROM_ITS_OWN_ACT, { files: {}, lines: [] }, (file) => DRIVES_THE_REAL_PI.test(file));
});

test("no wait asks /estafette together with the keeper's doctor, which looks for other members for seconds each time", async () => {
  await wantOnlyExempt(ASKS_THE_KEEPERS_DOCTOR_AGAIN_AND_AGAIN, { files: {}, lines: [] });
});

test("the extension starts no program but the server and, by run-without-key.ts, those that are not to have the member's key", async () => {
  const isOfTheExtension = (file: string) => SOURCE.test(file) && !NOT_OF_THE_EXTENSION.test(file);
  await wantOnlyExempt(COULD_START_A_PROGRAM, MAY_START, isOfTheExtension, dirname(import.meta.dirname));
});
