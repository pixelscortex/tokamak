import { mkdir, readFile, realpath, rename, stat, writeFile } from "node:fs/promises";
import { dirname, isAbsolute, join } from "node:path";
import { fileURLToPath } from "node:url";
import { type CallerActionContext, action, v } from "@tokamaq/sdk";

async function readLines(stream: AsyncIterable<string>) {
  const lines = [];
  for await (const line of stream) lines.push(line);
  return lines;
}

function powershell(script: string): readonly [string, ...string[]] {
  return [
    "powershell",
    "-NoProfile",
    "-NonInteractive",
    "-EncodedCommand",
    Buffer.from(script, "utf16le").toString("base64"),
  ];
}

export const turn = action({
  on: "caller",
  args: { prompt: v.string() },
  async handler(ctx, { prompt }) {
    const proc = ctx.proc(
      powershell(`
      [Console]::InputEncoding = [Text.UTF8Encoding]::new($false)
      [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
      [Console]::WriteLine([Console]::ReadLine())
    `),
    );
    proc.write(JSON.stringify({ type: "assistant", text: prompt }) + "\n");
    proc.closeInput();
    const [out, err, code] = await Promise.all([readLines(proc.stdout), readLines(proc.stderr), proc.exited]);
    if (code !== 0) throw new Error(err.join("\n"));
    return { platform: process.platform, event: JSON.parse(out.join("\n")) };
  },
});

async function git(ctx: CallerActionContext, cwd: string, ...args: string[]) {
  const proc = ctx.proc(["git", "-c", "core.hooksPath=/dev/null", "-c", "core.autocrlf=false", ...args], {
    cwd,
    env: { ...process.env, GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "NUL", GIT_TERMINAL_PROMPT: "0" },
  });
  proc.closeInput();
  const [out, err, code] = await Promise.all([readLines(proc.stdout), readLines(proc.stderr), proc.exited]);
  if (code !== 0) throw new Error(`git ${args[0]} (${code}): ${err.join("\n")}`);
  return out.join("\n");
}

export const copy = action({
  on: "caller",
  args: { remoteUrl: v.string(), commit: v.string() },
  async handler(ctx, { remoteUrl, commit }) {
    const data = process.env.TOKAMAQ_APP_DATA_DIR;
    if (!data || !isAbsolute(data)) throw new Error("Expected the Runner data directory");
    const path = join(data, "member workspace", "project copy");
    const remote = fileURLToPath(remoteUrl);
    if (!isAbsolute(remote) || !(await stat(remote)).isDirectory())
      throw new Error("Expected a local Git origin");
    const parent = dirname(path);
    const stage = join(parent, "staged copy");
    await mkdir(parent, { recursive: true });
    await git(ctx, parent, "clone", "--quiet", "--no-checkout", "--", remote, stage);
    await git(ctx, stage, "checkout", "--quiet", "--detach", commit);
    await rename(stage, path);
    return realpath(path);
  },
});

export const update = action({
  on: "caller",
  args: { path: v.string(), commit: v.string() },
  async handler(ctx, { path, commit }) {
    await git(ctx, path, "fetch", "--quiet", "origin");
    await git(ctx, path, "checkout", "--quiet", "--detach", commit);
    return readFile(join(path, "tracked.txt"), "utf8");
  },
});

export const hold = action({
  on: "caller",
  args: { path: v.string() },
  async handler(ctx, { path }) {
    const proc = ctx.proc(
      powershell(`
      $ErrorActionPreference = 'Stop'
      $p = Start-Process -NoNewWindow -PassThru -FilePath (Get-Process -Id $PID).Path -ArgumentList '-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 90'
      [Console]::WriteLine("$PID $($p.Id)")
      Start-Sleep -Seconds 90
    `),
    );
    for await (const line of proc.stdout) {
      await writeFile(path, JSON.stringify({ host: process.pid, programs: line.split(" ").map(Number) }));
    }
    return proc.exited;
  },
});
