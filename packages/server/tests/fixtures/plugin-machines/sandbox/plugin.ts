import { definePlugin } from "@tokamaq/sdk";

export default definePlugin({
  id: "sandbox-test",
  name: "Test sandbox",
  version: "1.0.0",
  depends: ["auth", "machine-outsider"],
});
