import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";

test("the root's package.json has no script and no dependency, since pi installs it at every person's machine", async () => {
  const manifest = JSON.parse(await readFile(`${import.meta.dirname}/../../../package.json`, "utf8")) as object;

  assert.deepEqual(["scripts", "dependencies"].filter((key) => key in manifest), []);
});
