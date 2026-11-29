import { execFileSync } from "node:child_process";
import {
  cpSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmdirSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
// Publish dependencies before the packages that use them.
export const packages = ["sdk", "ui", "build", "runtime"];
const versionPattern = /^0\.1\.0-dev\.([1-9][0-9]*)$/;
const dependencyFields = ["dependencies", "devDependencies", "optionalDependencies", "peerDependencies"];

export function devVersion(version) {
  if (!versionPattern.test(version)) throw new Error(`Expected 0.1.0-dev.N (N >= 1); got ${version}`);
  return version;
}

export function nextVersion(tags) {
  let latest = 0n;
  for (const tag of tags) {
    const match = tag.startsWith("v") && versionPattern.exec(tag.slice(1));
    if (match && BigInt(match[1]) > latest) latest = BigInt(match[1]);
  }
  return `0.1.0-dev.${latest + 1n}`;
}

export function verifyPackedManifest(manifest, name, version) {
  if (manifest.name !== `@tokamaq/${name}` || manifest.version !== version)
    throw new Error(`Unexpected name or version in ${name} tarball`);
  if (manifest.private) throw new Error(`${name} tarball is private`);
  if (manifest.publishConfig?.access !== "public" || manifest.publishConfig?.tag !== "dev")
    throw new Error(`${name} tarball must publish as public with the dev tag`);
  for (const field of dependencyFields) {
    for (const [dependency, range] of Object.entries(manifest[field] ?? {})) {
      if (range.includes("workspace:"))
        throw new Error(`${name} tarball still uses ${range} for ${dependency}`);
      if (packages.some((item) => dependency === `@tokamaq/${item}`) && range !== version)
        throw new Error(`${name} tarball must use exactly ${version} for ${dependency}`);
    }
  }
}

export function removeTempTree(directory) {
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    const path = join(directory, entry.name);
    if (entry.isDirectory()) removeTempTree(path);
    else unlinkSync(path);
  }
  rmdirSync(directory);
}

export function packDev(version, destination) {
  devVersion(version);
  const output = resolve(destination);
  mkdirSync(output, { recursive: true });
  // Let Bun rewrite workspace ranges, without changing the checkout or its lockfile.
  const staging = mkdtempSync(join(tmpdir(), "tokamaq-pack-"));
  const workspaces = packages.map((name) => `packages/${name}`);
  const writeManifest = (directory, data) =>
    writeFileSync(join(directory, "package.json"), JSON.stringify(data, null, 2) + "\n");
  try {
    writeManifest(staging, { private: true, workspaces });
    for (const workspace of workspaces) {
      const source = join(root, workspace);
      const target = join(staging, workspace);
      const manifest = JSON.parse(readFileSync(join(source, "package.json"), "utf8"));
      mkdirSync(target, { recursive: true });
      for (const file of [...manifest.files, "README.md"]) {
        mkdirSync(resolve(target, file, ".."), { recursive: true });
        cpSync(join(source, file), join(target, file), { recursive: true });
      }
      cpSync(join(root, "LICENSE"), join(target, "LICENSE"));
      writeManifest(target, { ...manifest, version });
    }

    return packages.map((name) => {
      execFileSync(process.execPath, ["pm", "pack", "--destination", output], {
        cwd: join(staging, "packages", name),
        stdio: "inherit",
      });
      const tarball = join(output, `tokamaq-${name}-${version}.tgz`);
      const manifest = JSON.parse(
        execFileSync("tar", ["-xOzf", tarball, "package/package.json"], { encoding: "utf8" }),
      );
      verifyPackedManifest(manifest, name, version);
      return tarball;
    });
  } finally {
    removeTempTree(staging);
  }
}

if (import.meta.main) {
  const [command, version, destination] = process.argv.slice(2);
  if (command === "next" && version === undefined) {
    const tags = execFileSync("git", ["tag", "--list", "v0.1.0-dev.*"], { cwd: root, encoding: "utf8" });
    console.log(nextVersion(tags.trim().split("\n")));
  } else if (command === "pack" && version && destination) {
    packDev(version, destination);
  } else {
    throw new Error("Usage: publish-dev.mjs next | pack <version> <output-directory>");
  }
}
