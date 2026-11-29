import { execFileSync } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join, resolve, sep } from "node:path";
import { packDev, packages, removeTempTree } from "./publish-dev.mjs";

const checkout = realpathSync(resolve(import.meta.dirname, ".."));
// The builder looks for built plugins in the folders beside the project, so
// the project gets a parent of its own, not the shared temporary folder.
const parent = realpathSync(mkdtempSync(join(tmpdir(), "tokamaq-npm-smoke-")));
const cwd = join(parent, "plugin");
mkdirSync(cwd);
const bun = (...args) => execFileSync(process.execPath, args, { cwd, stdio: "inherit" });

try {
  if (cwd === checkout || cwd.startsWith(checkout + sep))
    throw new Error("Set TMPDIR to a directory outside the checkout");

  const tarballs = packDev("0.1.0-dev.1", join(cwd, "tarballs"));
  cpSync(join(import.meta.dirname, "publish-dev-fixture"), cwd, { recursive: true });
  const dependencies = Object.fromEntries(
    packages.map((name, i) => [`@tokamaq/${name}`, `file:./tarballs/${basename(tarballs[i])}`]),
  );
  writeFileSync(
    join(cwd, "package.json"),
    JSON.stringify({
      name: "npm-smoke",
      private: true,
      type: "module",
      scripts: { build: "tokamaq-build" },
      // Redirect unpublished transitive versions to the matching local archives.
      overrides: dependencies,
      dependencies: { ...dependencies, "solid-js": "2.0.0", "@solidjs/web": "2.0.0", tailwindcss: "4.3.5" },
      devDependencies: { "@types/node": "26.6.6", typescript: "5.9.3", vite: "8.3.6" },
    }),
  );

  bun("install", "--linker", "isolated");
  for (const name of packages) {
    const installed = realpathSync(join(cwd, "node_modules/@tokamaq", name));
    if (!installed.startsWith(cwd + sep))
      throw new Error(`@tokamaq/${name} resolved outside the smoke project`);
  }
  bun("run", "build");
  bun("run", "tsc", "--project", "src/server/tsconfig.json");
  bun("run", "tsc", "--project", "src/client/tsconfig.json");

  const { entries } = JSON.parse(readFileSync(join(cwd, "dist/manifest.json"), "utf8"));
  if (!entries.server || !entries.ui?.code || !entries.ui.css)
    throw new Error("Build did not emit server, UI and CSS");
  console.log("Plugin built and type-checked from installed npm tarballs.");
} finally {
  removeTempTree(parent);
}
