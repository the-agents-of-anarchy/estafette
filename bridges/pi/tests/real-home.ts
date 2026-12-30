import assert from "node:assert/strict";
import { access, mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import type { TestContext } from "node:test";

import { keeperBeside } from "../program.ts";
import { type Ending, failuresOfEndings, run } from "./bounded.ts";
import { EVENT_WITHIN_MS, flagOfTheHarnessIn, Member, RealPi } from "./real-pi.ts";
import { HELP_OF_AN_OLDER_PROGRAM, putScript } from "./scene.ts";
import { StandInModel } from "./stand-in-model.ts";

const REPOSITORY = resolve(import.meta.dirname, "../../..");
const SETTINGS = {
  defaultProvider: "stand-in",
  defaultModel: "stand-in",
  compaction: { keepRecentTokens: 1 },
  extensions: [`${import.meta.dirname}/slow-extension.ts`, `${import.meta.dirname}/subagent-extension.ts`],
};

/** Where what a home starts finds the programs of the system, and node. */
export const PROGRAMS = [dirname(process.execPath), "/usr/bin", "/bin"].join(":");

/** What a home has started, whoever's cards it was for, and every pi among it. */
interface Started {
  readonly endings: Ending[];
  readonly pis: RealPi[];
}

/** A person's home in a scratch directory, with the real estafette program and its keeper, whose doctor alone is passed over where the harness asks for itself, this package installed in the real pi, and a stand-in for the model. */
export class RealHome {
  readonly path: string;
  readonly program: string;
  readonly keeper: string;
  readonly model: StandInModel;
  readonly #started: Started;
  readonly #environment: Record<string, string>;

  private constructor(started: Started, path: string, program: string, model: StandInModel, variables: Record<string, string> = {}) {
    this.#started = started;
    this.path = path;
    this.program = program;
    this.keeper = keeperBeside(program);
    this.model = model;
    this.#environment = {
      HOME: path,
      XDG_RUNTIME_DIR: path,
      PATH: PROGRAMS,
      PI_OFFLINE: "1",
      ...variables,
    };
  }

  /** Sets up a home for the program that the gate names. */
  static async of(test: TestContext): Promise<RealHome> {
    const named = process.env["ESTAFETTE_PROGRAM"];
    assert.ok(named, "ESTAFETTE_PROGRAM names no program for this test to run: give `just gate::check-pi` one that stands");
    const path = await mkdtemp("/tmp/estafette-pi-");
    const model = await StandInModel.started();
    const started: Started = {
      endings: [
        { of: path, end: () => rm(path, { recursive: true }) },
        { of: "the model", end: () => model.end() },
      ],
      pis: [],
    };
    test.after(() => endAll(started));
    const home = new RealHome(started, path, resolve(named), model);
    await mkdir(dirname(home.installedProgram), { recursive: true });
    await symlink(home.program, home.installedProgram);
    await access(home.keeper);
    await putScript(keeperBeside(home.installedProgram), `if [ "$1" = doctor ] && [ -e '${flagOfTheHarnessIn(path)}' ]; then echo "cards: ok"; exit; fi\nexec '${home.keeper}' "$@"`);
    await mkdir(`${path}/.pi/agent`, { recursive: true });
    await writeFile(`${path}/.pi/agent/models.json`, JSON.stringify(model.configuration));
    await writeFile(`${path}/.pi/agent/settings.json`, JSON.stringify(SETTINGS));
    await RealPi.install(REPOSITORY, home.#environment, path);
    return home;
  }

  /** The link to the program where the installer puts it. */
  get installedProgram(): string {
    return `${this.path}/.local/bin/estafette`;
  }

  /** Gives the same home with further variables in the environment of what it starts. */
  withVariables(variables: Record<string, string>): RealHome {
    return new RealHome(this.#started, this.path, this.program, this.model, variables);
  }

  /** Runs one command of the estafette program in this home, and gives what it printed. */
  estafette(...parameters: readonly [string, ...string[]]): Promise<string> {
    return run(EVENT_WITHIN_MS, `\`estafette ${parameters[0]}\` has run`, [this.program, ...parameters], { env: this.#environment, cwd: this.path });
  }

  /** Has the keeper do what a person types to it in this home, and gives what it printed. */
  typeToTheKeeper(...parameters: readonly [string, ...string[]]): Promise<string> {
    return run(EVENT_WITHIN_MS, `\`estafette-keeper ${parameters[0]}\` has run`, [this.keeper, ...parameters], { env: this.#environment, cwd: this.path });
  }

  /** Registers the program's server with pi in the person's own `mcp.json`, by the extension's name unless told otherwise, beside the keeper that no installation moves. */
  async registerServerByHand(name = "estafette", program = this.installedProgram): Promise<void> {
    const own = { mcpServers: { [name]: { command: program, args: ["mcp", "--keeper", this.keeper], exposure: "direct" } } };
    await writeFile(`${this.path}/.pi/agent/mcp.json`, JSON.stringify(own));
  }

  /** Puts in the installed program's place one whose help names no keeper and which otherwise is the program. */
  async installOlderProgram(): Promise<void> {
    await putScript(this.installedProgram, `if [ "$1" = help ]; then ${HELP_OF_AN_OLDER_PROGRAM}; exit; fi\nexec '${this.program}' "$@"`);
  }

  /** Puts in the installed program's place one whose server ends at once and which otherwise is the program. */
  async installProgramWhoseServerEnds(): Promise<void> {
    await putScript(this.installedProgram, `[ "$1" = mcp ] && exit 1\nexec '${this.program}' "$@"`);
  }

  /** Starts pi with parameters of its command line, and ends it with the test. */
  startPi(...parameters: string[]): RealPi {
    const pi = new RealPi(parameters, this.#environment, this.path);
    this.#started.endings.push({ of: "pi", end: () => pi.end() });
    this.#started.pis.push(pi);
    return pi;
  }

  /** Has a pi of its own answer a prompt with parameters of its command line, and gives what it printed. */
  runPi(...parameters: string[]): Promise<string> {
    return RealPi.run(parameters, this.#environment, this.path);
  }

  /** Joins another member under a name, and ends it with the test. */
  async member(name: string): Promise<Member> {
    const member = new Member([this.program, "mcp", "--keeper", this.keeper], this.#environment, this.path);
    this.#started.endings.push({ of: name, end: () => member.end() });
    await member.join(name);
    return member;
  }
}

/** Ends all that was started, the latest first and whichever ending fails, and only then wants no ending and no extension in any pi to have failed. */
async function endAll({ endings, pis }: Started): Promise<void> {
  const failures = await failuresOfEndings(EVENT_WITHIN_MS, endings);
  assert.deepEqual([...failures, ...pis.flatMap((pi) => pi.failures)], []);
}
