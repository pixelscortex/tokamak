import { tokamaq } from "@tokamaq/build/vite";
import { defineConfig } from "vite";

export default defineConfig({ plugins: [tokamaq()] });
