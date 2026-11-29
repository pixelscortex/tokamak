import { expect, test } from "bun:test";
import { devVersion, nextVersion, verifyPackedManifest } from "./publish-dev.mjs";

test("accepts positive development versions only", () => {
  expect(devVersion("0.1.0-dev.1")).toBe("0.1.0-dev.1");
  for (const version of [
    "v0.1.0-dev.1",
    "0.1.1-dev.1",
    "0.1.0",
    "0.1.0-dev.0",
    "0.1.0-dev.01",
    "0.1.0-dev.1+test",
  ]) {
    expect(() => devVersion(version)).toThrow("Expected 0.1.0-dev.N");
  }
});

test("increments the highest matching tag numerically", () => {
  expect(nextVersion([])).toBe("0.1.0-dev.1");
  expect(
    nextVersion([
      "v0.1.0-dev.10",
      "nightly",
      "v0.1.0-dev.9",
      "v0.1.0-dev.99-extra",
      "v0.2.0-dev.20",
      "0.1.0-dev.20",
    ]),
  ).toBe("0.1.0-dev.11");
});

test("rejects private archives, workspace ranges and incorrect publication settings", () => {
  const version = "0.1.0-dev.4";
  const valid = {
    name: "@tokamaq/build",
    version,
    dependencies: { "@tokamaq/sdk": version, vite: "8.3.6" },
    publishConfig: { access: "public", tag: "dev" },
  };
  expect(() => verifyPackedManifest(valid, "build", version)).not.toThrow();
  expect(() => verifyPackedManifest({ ...valid, private: true }, "build", version)).toThrow("private");
  expect(() =>
    verifyPackedManifest({ ...valid, peerDependencies: { "@tokamaq/ui": "workspace:*" } }, "build", version),
  ).toThrow("workspace:");
  expect(() =>
    verifyPackedManifest({ ...valid, dependencies: { "@tokamaq/sdk": "^" + version } }, "build", version),
  ).toThrow("exactly");
  expect(() =>
    verifyPackedManifest(
      { ...valid, publishConfig: { ...valid.publishConfig, tag: "latest" } },
      "build",
      version,
    ),
  ).toThrow("dev tag");
});
