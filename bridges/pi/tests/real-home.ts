import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import type { TestContext } from "node:test";

import { type Ending, failuresOfEndings, run } from "./bounded.ts";
import { EVENT_WITHIN_MS, Member, RealPi } from "./real-pi.ts";
import { StandInModel } from "./stand-in-model.ts";

const REPOSITORY = resolve(import.meta.dirname, "../../..");
const SETTINGS = {
  defaultProvider: "stand-in",
  defaultModel: "stand-in",
  compaction: { keepRecentTokens: 1 },
  extensions: [`${import.meta.dirname}/slow-extension.ts`],
};

/** What a home has started, whoever's cards it was for, and every pi among it. */
interface Started {
  readonly endings: Ending[];
  readonly pis: RealPi[];
}

/** A person's home in a scratch directory, with the real estafette program, this package installed in the real pi, and a stand-in for the model. */
export class RealHome {
  readonly path: string;
  readonly program: string;
  readonly model: StandInModel;
  readonly #started: Started;
  readonly #environment: Record<string, string>;

  private constructor(started: Started, path: string, program: string, model: StandInModel, variables: Record<string, string> = {}) {
    this.#started = started;
    this.path = path;
    this.program = program;
    this.model = model;
    this.#environment = {
      HOME: path,
      XDG_RUNTIME_DIR: path,
      PATH: [dirname(process.execPath), "/usr/bin", "/bin"].join(":"),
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
    const member = new Member(this.program, this.#environment, this.path);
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
