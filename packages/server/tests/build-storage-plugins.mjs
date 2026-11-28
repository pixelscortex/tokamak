import { cp, mkdir, symlink, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const workspace = fileURLToPath(new URL("../../../", import.meta.url));
const fixture = fileURLToPath(new URL("fixtures/storage_plugins", import.meta.url));
for (const id of ["storage-one", "storage-two"]) {
  const root = join(process.argv[2], id);
  await mkdir(root, { recursive: true });
  await writeFile(join(root, "package.json"), JSON.stringify({ name: id, version: "1.0.0", type: "module" }));
  await symlink(join(workspace, "app/node_modules"), join(root, "node_modules"), "dir");
  await writeFile(
    join(root, "plugin.ts"),
    `import { definePlugin } from "@tokamak/sdk";
export default definePlugin({ id: "${id}", version: "1.0.0" });`,
  );
  await writeFile(
    join(root, "vite.config.ts"),
    `import { tokamak } from ${JSON.stringify(join(workspace, "packages/build/src/vite.ts"))};
export default { plugins: [tokamak({ ui: false })] };`,
  );
  await cp(fixture, join(root, "src/server"), { recursive: true });
  const child = Bun.spawn([process.execPath, join(workspace, "packages/build/src/build.ts"), root], {
    cwd: workspace,
    stdout: "inherit",
    stderr: "inherit",
  });
  if ((await child.exited) !== 0) throw new Error(`Storage fixture failed to build: ${id}`);
}
