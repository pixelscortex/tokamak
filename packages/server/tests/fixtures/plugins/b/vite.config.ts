import "../setup.mjs";
import { tokamaq } from "../../../../../build/src/vite.ts";
export default {
  plugins: [
    tokamaq({
      ui: false,
      plugin: {
        id: "b",
        version: "1.0.0",
        exports: "./api.ts",
      },
    }),
  ],
};
