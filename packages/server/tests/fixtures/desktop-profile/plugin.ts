import { definePlugin } from "@tokamaq/sdk";

export default definePlugin({
  id: "fixture-desktop-profile",
  version: "1.0.0",
  depends: ["fixture-runner-routing"],
});
