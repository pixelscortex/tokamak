import "../setup.mjs";
import { tokamaq } from "../../../../../build/src/vite.ts";
export default {
  plugins: [
    tokamaq({
      ui: false,
      plugin: {
        id: "a",
        version: "1.0.0",
        exports: "./api.ts",
        depends: { b: "^1" },
      },
    }),
  ],
};
