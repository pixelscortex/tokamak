/** Static package conventions. Never import or evaluate an authored descriptor. */
import { basename, resolve } from "node:path";
import { existsSync } from "node:fs";
export { clientEntry, readDescriptor } from "@tokamaq/sdk/internal/build";

export function serverModule(root: string, module: string): string {
  return existsSync(resolve(root, "src/server")) ? basename(module) : module;
}
