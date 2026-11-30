// Lint config for Tokamaq plugin UIs. Oxlint: "extends": ["<path to>/@tokamaq/ui/lint/oxlint.json"].
// ESLint (flat config):
//   import { tokamaq } from "@tokamaq/ui/lint";
//   import tsParser from "@typescript-eslint/parser";
//   export default [tokamaq({ files: ["src/client/**/*.tsx"], parser: tsParser })];
import { plugin as shadcn } from "@shadcn/lint";
import { plugin } from "./plugin.js";
import config from "./oxlint.json" with { type: "json" };

export { plugin };
export const rules = config.rules;
export const settings = config.settings;

export function tokamaq({ files = ["**/*.{tsx,jsx}"], parser } = {}) {
  return {
    files,
    languageOptions: parser ? { parser, parserOptions: { ecmaFeatures: { jsx: true } } } : {},
    plugins: { shadcn, tokamaq: plugin },
    settings,
    rules,
  };
}
