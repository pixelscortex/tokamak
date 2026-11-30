import { mkdir, mkdtemp } from "node:fs/promises";
import { join } from "node:path";
import { startRunner } from "../../../e2e/fake-agent/harness.mjs";
import { cleanScratch } from "./support/scratch.mjs";

const scratch = await mkdtemp(join(process.env.RUNNER_TEMP, "tokamaq-install-repro-"));
const plugins = join(scratch, "plugins");
await mkdir(plugins);
const local = await startRunner({
  binary: process.argv[2],
  plugins,
  directory: join(scratch, "runner"),
  quiet: true,
});
console.log(`::add-mask::${local.endpoint.token}`);
try {
  const { http, token } = local.endpoint;
  const response = await fetch(http + "/plugins/install", {
    method: "POST",
    headers: { authorization: `Bearer ${token}`, "content-type": "application/json" },
    body: JSON.stringify({
      repo: "pixelscortex/tokamaq-plugins",
      tag: "v0.1.0-dev.1",
      plugins: [
        "agent-proxy",
        "basic-auth",
        "chat",
        "ai",
        "ai-profiles",
        "claude",
        "code",
        "code-sync",
        "codex",
      ],
    }),
    signal: AbortSignal.timeout(90_000),
  });
  const result = await response.json();
  const reason = result.error ?? result.results?.find((row) => row.status === "failed")?.reason;
  // This fresh local Runner has never received any live keys or data.
  console.log(
    `Local install: HTTP ${response.status}${
      reason
        ? ` (${String(reason)
            .replaceAll(/[\r\n]/g, " ")
            .slice(0, 500)})`
        : ""
    }`,
  );
  if (!response.ok) process.exitCode = 1;
} finally {
  await local.stop();
  await cleanScratch(scratch);
}
