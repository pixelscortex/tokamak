// Private desktop-style Runner on a disposable workspace, for test clients.
import { spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { mkdir } from "node:fs/promises";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { runnerLauncher } from "../../packages/runtime/js/runner";

export async function startRunner({
  binary,
  plugins,
  directory,
  env,
  onClosedFrame,
  onStderrLine,
  quiet = false,
}: {
  binary: string;
  plugins: string;
  directory: string;
  env?: NodeJS.ProcessEnv;
  onClosedFrame?: Parameters<typeof runnerLauncher>[1];
  quiet?: boolean;
  onStderrLine?: (line: string) => void;
}) {
  await mkdir(directory, { recursive: true, mode: 0o700 });
  const token = randomBytes(32).toString("hex");
  const child = spawn(binary, ["--desktop", "--data", join(directory, "store"), "--plugins", plugins], {
    env: { ...process.env, ...env },
    stdio: ["pipe", "pipe", onStderrLine ? "pipe" : quiet ? "ignore" : "inherit"],
    windowsHide: true,
  });
  child.stdin!.on("error", () => {});
  const exited = new Promise<number | null>((resolve, reject) => {
    child.once("exit", resolve);
    child.once("error", reject);
  });
  const lines = createInterface({ input: child.stdout! });
  const errors = child.stderr && createInterface({ input: child.stderr });
  errors?.on("line", (line) => {
    console.error(line);
    onStderrLine?.(line);
  });
  let stopping: Promise<number | null> | undefined;
  function stop() {
    if (stopping) return stopping;
    child.stdin!.end();
    const deadline = setTimeout(() => child.kill("SIGKILL"), 5000);
    return (stopping = exited.finally(() => {
      clearTimeout(deadline);
      lines.close();
      errors?.close();
    }));
  }

  let deadline: ReturnType<typeof setTimeout> | undefined;
  try {
    const ws = await Promise.race([
      new Promise<string>((resolve, reject) => {
        deadline = setTimeout(() => reject(new Error("Runner readiness timed out")), 30_000);
        lines.on("line", (line) => {
          const match = /^Tokamaq listening on (ws:\/\/127\.0\.0\.1:\d+\/ws)$/.exec(line);
          if (match) resolve(match[1]);
          else if (line.startsWith("Tokamaq store busy: ")) reject(new Error(line));
        });
        child.stdin!.write(token + "\n");
      }),
      exited.then((status) => {
        throw new Error(`Runner exited before readiness: ${status}`);
      }),
    ]);
    const endpoint = { ws, http: new URL(ws).origin.replace(/^ws:/, "http:"), token };
    let revision = 0;
    function setRemote(remote: { origin: string; key: string } | null) {
      const next = ++revision;
      const frame = JSON.stringify({ revision: next, remote }) + "\n";
      if (!remote) {
        child.stdin!.write(frame);
        return Promise.resolve();
      }
      return new Promise<void>((resolve, reject) => {
        const match = (line: string) => {
          if (line !== `Tokamaq connected remote: ${next}`) return;
          clearTimeout(timeout);
          lines.off("line", match);
          resolve();
        };
        const timeout = setTimeout(() => {
          lines.off("line", match);
          reject(new Error("Runner did not register with the shared server"));
        }, 5000);
        lines.on("line", match);
        child.stdin!.write(frame);
      });
    }
    return { endpoint, launch: runnerLauncher(async () => endpoint, onClosedFrame), exited, stop, setRemote };
  } catch (error) {
    await stop().catch(() => {});
    throw error;
  } finally {
    clearTimeout(deadline);
  }
}
