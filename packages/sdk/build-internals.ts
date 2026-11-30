// Internal compiler interface shared by the window builder and window test config.
export { eventNamespace, reservedAttribute } from "./component-actions.ts";
export {
  attributeFilters,
  flattenAttributes,
  isAriaAttribute,
  isSearchAttribute,
  resolveScreenSearch,
  screenElements,
  screenTarget,
  type ScreenSearch,
  type ScreenTree,
  unnamedTargetWarning,
} from "./screen-search.ts";
export { Visibility } from "./src/visibility.ts";
export { windowStateModule } from "./src/window-state-protocol.ts";
export { clientEntry } from "./tools/client-entry.mjs";
export {
  definitionInfo,
  pluginCompilerOptions,
  runtimeExportNames,
  serverConfigPath,
} from "./tools/plugin-compiler.mjs";
export { readDescriptor } from "./tools/plugin-descriptor.ts";
export { isInternalReferenceModule, isServerModule, serverDirectory } from "./tools/server-files.mjs";
