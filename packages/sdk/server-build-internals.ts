// Internal interface for the Bun artifact builder's server-side compilation.
export { declaresAccessTo } from "./src/plugin.ts";
export { contractDeclarations, contractEntry } from "./tools/contracts.mjs";
export { httpActionEntry } from "./tools/http-actions.mjs";
export { functionPlacement, lanes, moduleName, runnerFunction, runnerProvider } from "./tools/placement.mjs";
export {
  assertPluginResolution,
  checkPluginImports,
  parsePluginSpecifier,
  pluginReferenceSource,
} from "./tools/plugin-boundary.mjs";
