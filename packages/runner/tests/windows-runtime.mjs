// Real shared Server, desktop Runner and local plugin host. No provider login.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { cp, mkdir, readFile, realpath, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import { Readable } from "node:stream";
import {
  build,
  connect,
  copySource,
  startRunner,
  startServer,
  within,
  workspace,
} from "../../../e2e/fake-agent/harness.mjs";
import { createApi } from "../../sdk/src/index.ts";
import { installSignInFixture, signInMember } from "../../server/tests/sign-in-fixture.mjs";
import { cleanScratch } from "./support/scratch.mjs";

const [server, runner, scratchArg] = process.argv.slice(2);
assert.equal(process.platform, "win32");
assert.ok(scratchArg, "pass a disposable directory created with mktemp -d");
const scratch = await realpath(scratchArg);
const id = "fixture-windows-runtime";
const api = createApi(id).run;
const cleanup = [];
const servers = [];
const ownerToken = "windows-runtime-test-bootstrap-key";
const plugins = join(scratch, "plugins");
const repo = join(scratch, "Git origin with spaces");

async function processHandles(pids) {
  const script = `
    $ErrorActionPreference = 'Stop'
    $processes = @(${pids.join(",")}) | ForEach-Object { Get-Process -Id $_ }
    foreach ($p in $processes) {
      $null = $p.Handle
      if ($p.HasExited) { throw "Process exited before cancellation: $($p.Id)" }
    }
    [Console]::WriteLine("ready")
    $null = [Console]::ReadLine()
    foreach ($p in $processes) {
      if (!$p.WaitForExit(5000)) { throw "Process survived cancellation: $($p.Id)" }
    }
  `;
  const child = Bun.spawn(
    [
      "powershell",
      "-NoProfile",
      "-NonInteractive",
      "-EncodedCommand",
      Buffer.from(script, "utf16le").toString("base64"),
    ],
    {
      stdin: "pipe",
      stdout: "pipe",
      stderr: "inherit",
    },
  );
  cleanup.push(async () => {
    if (child.exitCode === null) child.kill();
    await child.exited;
  });
  const reader = createInterface({ input: Readable.fromWeb(child.stdout) });
  cleanup.push(() => reader.close());
  await within(
    new Promise((resolve, reject) => {
      reader.once("line", (line) => (line === "ready" ? resolve() : reject(new Error(line))));
      reader.once("close", () => reject(new Error("Could not open live process handles")));
    }),
    "live cancellation targets",
  );
  return async () => {
    child.stdin.write("\n");
    child.stdin.end();
    assert.equal(await within(child.exited, "Windows process tree termination"), 0);
  };
}

async function installAgentFixtures(appData) {
  const npm = join(appData, "npm");
  const bin = join(npm, "node_modules", "fixture-agent", "bin");
  await mkdir(bin, { recursive: true });
  await writeFile(
    join(npm, "fixture-agent.cmd"),
    [
      "@ECHO off",
      "GOTO start",
      ":find_dp0",
      "SET dp0=%~dp0",
      "EXIT /b",
      ":start",
      "SETLOCAL",
      "CALL :find_dp0",
      'IF EXIST "%dp0%\\node.exe" (',
      '  SET "_prog=%dp0%\\node.exe"',
      ") ELSE (",
      '  SET "_prog=node"',
      ")",
      'endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & set PATHEXT=%PATHEXT:;.JS;=;% & "%_prog%"  "%dp0%\\node_modules\\fixture-agent\\bin\\agent.cjs" %*',
      "",
    ].join("\r\n"),
  );
  await writeFile(
    join(bin, "agent.cjs"),
    `const { spawn } = require("node:child_process");
    const [command, ...args] = process.argv.slice(2);
    if (command === "--version") {
      console.log(JSON.stringify({ version: "fixture-agent 1.0", parent: process.ppid, args }));
    } else if (command === "turn") {
      console.log(require("node:fs").readFileSync(0, "utf8").trim());
    } else if (command === "hold") {
      const child = spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"]);
      console.log(process.pid + " " + child.pid);
      setInterval(() => {}, 1000);
    } else {
      process.exitCode = 1;
    }`,
  );
  await writeFile(join(npm, "fixture-batch.bat"), '@echo off\r\nnode.exe "%~dp0batch.cjs" %*\r\n');
  await writeFile(join(npm, "batch.cjs"), "console.log(JSON.stringify(process.argv.slice(2)));\n");
}

try {
  await mkdir(repo, { recursive: true });
  const home = join(scratch, "test profile");
  await mkdir(home);
  const appData = join(home, "AppData %TEMP%");
  await installAgentFixtures(appData);
  const env = { HOME: home, USERPROFILE: home, APPDATA: appData };
  const git = (...args) =>
    execFileSync("git.exe", args, {
      cwd: repo,
      env: { ...process.env, ...env, GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "NUL" },
      encoding: "utf8",
    }).trim();
  const commit = async (text) => {
    await writeFile(join(repo, "tracked.txt"), text);
    git("add", "tracked.txt");
    git("-c", "user.email=fixture@example.com", "-c", "user.name=Fixture", "commit", "-qm", text);
    return git("rev-parse", "HEAD");
  };
  git("init", "-q");
  git("config", "core.autocrlf", "false");
  const before = await commit("first version");

  const sources = join(scratch, "source");
  await copySource(
    join(import.meta.dir, "fixtures/windows-runtime"),
    sources,
    join(workspace, "app/node_modules"),
  );
  build(sources);
  await mkdir(plugins);
  await cp(join(sources, "dist"), join(plugins, id), { recursive: true });
  await installSignInFixture(plugins);

  const address = await startServer({
    binary: server,
    dir: join(scratch, "shared server"),
    pluginsDir: plugins,
    shared: true,
    ownerToken,
    servers,
    cleanup,
    env,
  });
  const local = await startRunner({
    binary: runner,
    plugins,
    directory: join(scratch, "desktop"),
    env,
  });
  cleanup.push(local.stop);
  const member = await signInMember(address, ownerToken, "WindowsMember");
  const origin = new URL(address.replace(/^ws:/, "http:")).origin;
  await local.setRemote({ origin, key: member.key });
  // This client has no local worker transport. The Server must route the
  // caller actions to the attached desktop Runner using the member device.
  const client = await connect(address, { token: member.key, cleanup });
  const metacharacters = ['spaces "quotes" & %PATH% ^ !TEMP!', "", "trailing slash \\"];
  const probe = (program, args) =>
    within(client.action(api.probe, { program, args }), `program probe: ${program}`);
  const version = await probe("fixture-agent", ["--version", ...metacharacters]);
  assert.deepEqual(version.result, {
    version: "fixture-agent 1.0",
    parent: version.host,
    args: metacharacters,
  });
  assert.deepEqual((await probe("fixture-batch", metacharacters)).result, metacharacters);
  await assert.rejects(probe("fixture-batch.bat", ["before\nafter"]), /cannot be passed safely/);
  console.log("Windows npm shim discovery and batch argument forwarding passed");

  const turn = await within(client.action(api.turn, { prompt: "reply with café" }), "fake agent turn");
  assert.deepEqual(turn, {
    platform: "win32",
    event: { type: "assistant", text: "reply with café" },
  });
  console.log("Windows shared-server fake agent turn passed");

  const copy = join(scratch, "desktop", "member workspace", "project copy");
  const copied = await within(
    client.action(api.copy, { remoteUrl: pathToFileURL(repo).href, commit: before }),
    "Git copy",
  );
  assert.equal(copied, await realpath(copy));
  assert.equal(await readFile(join(copy, "tracked.txt"), "utf8"), "first version");
  const after = await commit("second version");
  const update = () => within(client.action(api.update, { path: copy, commit: after }), "Git update");
  assert.equal(await update(), "second version");
  console.log("Windows Git copy and update passed");

  const abort = new AbortController();
  const report = join(scratch, "running-programs.json");
  const holding = client.action(api.hold, { path: report }, { signal: abort.signal });
  const deadline = performance.now() + 10_000;
  let pids;
  while (!pids && performance.now() < deadline) {
    pids = await readFile(report, "utf8")
      .then(JSON.parse)
      .catch(() => undefined);
    if (!pids) {
      await Promise.race([
        holding.then(() => {
          throw new Error("Program exited before cancellation");
        }),
        Bun.sleep(25),
      ]);
    }
  }
  assert.ok(
    Number.isInteger(pids?.host) && pids.programs.length === 2 && pids.programs.every(Number.isInteger),
  );
  const waitForExit = await processHandles(pids.programs);
  abort.abort();
  await assert.rejects(holding, /cancel|abort/i);
  await waitForExit();
  assert.equal(await update(), "second version");
  console.log("Windows caller cancellation ended the program and its descendant");
} finally {
  for (const stop of cleanup.reverse()) await stop();
  for (const child of servers) {
    child.kill();
    await within(child.exited, "shared server shutdown");
  }
  await cleanScratch(scratch);
}
