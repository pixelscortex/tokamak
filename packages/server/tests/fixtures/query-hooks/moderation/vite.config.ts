import "../setup.mjs";

import { tokamaq } from "../../../../../build/src/vite.ts";
export default { plugins: [tokamaq({ ui: false })] };
