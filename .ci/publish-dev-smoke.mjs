// Builds a small plugin from the packed packages in a folder outside the
// checkout, the way a plugin author gets them from npm.
import { execFileSync } from "node:child_process";
import { cpSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const bun = (cwd, ...args) => execFileSync(process.execPath, args, { cwd, stdio: "inherit" });
// The builder looks for built plugins in the folders beside the project, so
// the project gets a parent of its own, not the shared temporary folder.
const parent = realpathSync(mkdtempSync(join(tmpdir(), "tokamaq-npm-smoke-")));
const plugin = join(parent, "plugin");

try {
  cpSync(join(import.meta.dirname, "publish-dev-fixture"), plugin, { recursive: true });
  const packages = {};
  for (const name of ["sdk", "ui", "build", "runtime"]) {
    const folder = join(root, "packages", name);
    const { version } = JSON.parse(readFileSync(join(folder, "package.json"), "utf8"));
    bun(folder, "pm", "pack", "--destination", join(plugin, "tarballs"), "--quiet");
    packages[`@tokamaq/${name}`] = `file:./tarballs/tokamaq-${name}-${version}.tgz`;
  }
  writeFileSync(
    join(plugin, "package.json"),
    JSON.stringify({
      name: "npm-smoke",
      private: true,
      type: "module",
      dependencies: { ...packages, "solid-js": "2.0.0", "@solidjs/web": "2.0.0", tailwindcss: "4.3.5" },
      devDependencies: { "@types/node": "26.6.6", typescript: "5.9.3", vite: "8.3.6" },
    }),
  );
  bun(plugin, "install", "--linker", "isolated");
  bun(plugin, "run", "tokamaq-build");
  bun(plugin, "run", "tsc", "--project", "src/server/tsconfig.json");
  bun(plugin, "run", "tsc", "--project", "src/client/tsconfig.json");
  console.log("Plugin built and type-checked from the packed npm packages.");
} finally {
  rmSync(parent, { recursive: true, force: true });
}
