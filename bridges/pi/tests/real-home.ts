import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import type { TestContext } from "node:test";

import { Member, RealPi } from "./real-pi.ts";
import { StandInModel } from "./stand-in-model.ts";

const REPOSITORY = resolve(import.meta.dirname, "../../..");
const SETTINGS = {
  defaultProvider: "stand-in",
  defaultModel: "stand-in",
  compaction: { keepRecentTokens: 1 },
  extensions: [`${import.meta.dirname}/slow-extension.ts`],
};

/** A person's home in a scratch directory, with the real estafette program, this package installed in the real pi, and a stand-in for the model. */
export class RealHome {
  readonly path: string;
  readonly program: string;
  readonly model: StandInModel;
  readonly #test: TestContext;
  readonly #environment: Record<string, string>;

  private constructor(test: TestContext, path: string, program: string, model: StandInModel, variables: Record<string, string> = {}) {
    this.#test = test;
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
    test.after(() => rm(path, { recursive: true }));
    const model = await StandInModel.started();
    test.after(() => model.end());
    const home = new RealHome(test, path, resolve(named), model);
    await mkdir(`${path}/.local/bin`, { recursive: true });
    await symlink(home.program, `${path}/.local/bin/estafette`);
    await mkdir(`${path}/.pi/agent`, { recursive: true });
    await writeFile(`${path}/.pi/agent/models.json`, JSON.stringify(model.configuration));
    await writeFile(`${path}/.pi/agent/settings.json`, JSON.stringify(SETTINGS));
    await RealPi.install(REPOSITORY, home.#environment, path);
    return home;
  }

  /** Gives the same home to whoever has the cards in a directory of their own. */
  withCardsIn(directory: string): RealHome {
    return new RealHome(this.#test, this.path, this.program, this.model, { ESTAFETTE_CARDS_DIR: directory });
  }

  /** Starts pi with parameters of its command line, and ends it with the test, wanting no extension to have failed in it. */
  startPi(...parameters: string[]): RealPi {
    const pi = new RealPi(parameters, this.#environment, this.path);
    this.#test.after(async () => {
      await pi.end();
      assert.deepEqual(pi.failures, []);
    });
    return pi;
  }

  /** Joins another member under a name, and ends it with the test. */
  async member(name: string): Promise<Member> {
    const member = await Member.joined(name, this.program, this.#environment, this.path);
    this.#test.after(() => member.end());
    return member;
  }
}
