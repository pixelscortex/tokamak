import { execFileSync } from "node:child_process";
import { mkdir, mkdtemp, readFile, realpath } from "node:fs/promises";
import { isAbsolute, join, relative } from "node:path";
import { connect, startRunner, watchQuery, within } from "../../../e2e/fake-agent/harness.mjs";
import { createApi } from "../../sdk/src/index.ts";
import { cleanScratch } from "./support/scratch.mjs";

const chat = createApi("chat");
const ai = createApi("ai");
const profiles = createApi("ai-profiles");
const sync = createApi("code-sync");
const [role, binary] = process.argv.slice(2);
const windows = role === "windows";
const run = [process.env.GITHUB_RUN_ID, process.env.GITHUB_RUN_ATTEMPT].join("-");
const title = `live-check ${run}`;
const ack = "The Mac copy verified the Windows edit.";
const file = "live-check.txt";
const initial = "original fixture";
const edited = "windows live check";
const reply = "Windows live check passed.";
const prompt = `${title}\nIn this Git working directory, replace the contents of ${file} with "${edited}". Do not stage, commit, push, use the network, or edit any other file. Reply exactly: ${reply}`;
const remote = "https://github.com/pixelscortex/tokamaq.git";
const cleanup = [];
let phase = "configuration";
let serverUnavailable = false;
let failed = false;

function check(condition, message) {
  if (!condition) throw new CheckError(message);
}
class CheckError extends Error {}

async function http(base, path, key, body, timeout = 15_000) {
  const target = new URL(path, base);
  const local = target.hostname === "127.0.0.1" && target.protocol === "http:";
  check(
    !target.username && !target.password && (local || target.origin === origin),
    "unexpected HTTP endpoint",
  );
  const response = await fetch(target, {
    redirect: "error",
    signal: AbortSignal.timeout(timeout),
    headers: {
      ...(key && { authorization: `Bearer ${key}` }),
      ...(body && { "content-type": "application/json" }),
    },
    ...(body && { method: "POST", body: JSON.stringify(body) }),
  });
  if (!local && response.status === 503) serverUnavailable = true;
  check(response.ok, `HTTP ${response.status}`);
  return response;
}

const origin = process.env.TOKAMAQ_LIVE_ORIGIN;
const usernameOrEmail = process.env.TOKAMAQ_LIVE_MEMBER;
const password = process.env.TOKAMAQ_LIVE_PASSWORD;
delete process.env.TOKAMAQ_LIVE_ORIGIN;
delete process.env.TOKAMAQ_LIVE_MEMBER;
delete process.env.TOKAMAQ_LIVE_PASSWORD;

function mask(key) {
  check(typeof key === "string" && /^[a-f0-9]{64}$/.test(key), "invalid device key");
  console.log(`::add-mask::${key}`);
}

async function install(local, catalog) {
  // Desktop's "On this machine" installs the matching release through loopback.
  const groups = new Map();
  const required = new Set(["chat", "ai", "ai-profiles", "agent-proxy", "codex", "code", "code-sync"]);
  for (const { plugin, source } of catalog.plugins) {
    // All recorded builds from this release are needed for plugin dependencies
    // and caller hooks, including providers the check does not select.
    if (!source || source.repo !== "pixelscortex/tokamaq-plugins") continue;
    required.delete(plugin.id);
    const group = groups.get(source.release) ?? [];
    group.push(plugin.id);
    groups.set(source.release, group);
  }
  check(!required.size, "required plugins have no supported release source");
  for (const [tag, plugins] of groups) {
    const response = await http(
      local.http,
      "/plugins/install",
      local.token,
      { repo: "pixelscortex/tokamaq-plugins", tag, plugins },
      90_000,
    );
    const { results } = await response.json();
    check(
      results.length >= plugins.length && results.every((row) => row.status !== "failed"),
      "local plugin install failed",
    );
  }
}

function call(client, ref, args, label, timeout = 45_000) {
  return within(client.action(ref, args, { signal: AbortSignal.timeout(timeout) }), label, timeout);
}
function ok(result, predicate) {
  const code =
    typeof result?.kind === "string" && /^[A-Za-z]{1,40}$/.test(result.kind) ? result.kind : undefined;
  check(predicate(result), code ? `unexpected result: ${code}` : "unexpected result");
  return result;
}
const git = (args, cwd) =>
  execFileSync("git", args, {
    cwd,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
    timeout: 45_000,
  }).trim();
const textAt = async (dir) => (await readFile(join(dir, file), "utf8")).trim();

async function runCodex(client, thread, messageId, folder, model, device) {
  phase = "run the Codex turn on Windows";
  console.log(prompt);
  const turn = ok(
    await call(
      client,
      ai.run.turn,
      {
        ...thread,
        windowId: title,
        messageId,
        folder,
        agentId: "codex",
        model,
        access: "full",
      },
      phase,
      180_000,
    ),
    (result) => Boolean(result?.turnId),
  );
  check(
    turn.state === "done",
    `Codex turn did not finish successfully${turn.state === "failed" ? " (failed)" : ""}`,
  );
  check((await textAt(folder)) === edited, "Codex did not edit the fixture on Windows");
  phase = "verify Windows published the turn's version";
  const version = await within(
    client.query(sync.versions.forTurn, { ...thread, turnId: turn.turnId }),
    phase,
  );
  check(version?.number === 1 && version.deviceId === device.id, "no version from the Windows device");
  console.log("Windows published code version 1");
}

async function send(client, directory, device) {
  phase = "member A's ChatGPT subscription profile";
  const selected = await within(client.query(profiles["thread-profiles"].selection, {}), phase);
  const model = selected?.agents?.codex?.[0]?.id;
  check(model, "select an existing ChatGPT profile for member A before dispatch");
  phase = "clone the Git fixture";
  git(["clone", "--quiet", "--no-tags", "--depth", "1", "--branch", `live-check/${run}`, remote, directory]);
  const folder = await realpath(directory);
  check((await textAt(folder)) === initial, "base file did not match");
  phase = "create test thread";
  const { threadId, messageId } = await within(
    client.mutation(chat.threads.start, { text: prompt, folder: { kind: "chosen", path: folder } }),
    phase,
  );
  cleanup.push(async () => {
    if (serverUnavailable) return;
    await within(client.mutation(chat.threads.remove, { threadId }), "delete test thread");
    console.log("Test thread removed");
  });
  const thread = { threadId };
  phase = "verify the thread inherited the profile";
  const assigned = await within(
    client.query(profiles["thread-profiles"].selection, { thread: threadId }),
    phase,
  );
  check(
    assigned?.id === selected.id && assigned?.agents?.codex?.some((choice) => choice.id === model),
    "thread did not inherit member A's ChatGPT profile",
  );
  phase = "record the Git base";
  ok(
    await call(client, sync.base.record, thread, phase),
    (base) => base?.kind === "remote" && base.remote === remote,
  );
  await runCodex(client, thread, messageId, folder, model, device);
  phase = "wait for member B to confirm the copy";
  const creator = await within(client.query(chat.threads.creator, thread), "verify thread creator");
  await watchQuery(client, chat.messages.list, thread, cleanup).until(
    phase,
    (rows) =>
      rows.some(
        (message) =>
          message.role === "user" &&
          message.author?.id &&
          message.author.id !== creator?.id &&
          message.parts.length === 1 &&
          message.parts[0].type === "text" &&
          message.parts[0].text === ack,
      ),
    360_000,
  );
  console.log(ack);
  phase = "verify the completed Codex reply";
  const messages = await within(client.query(chat.messages.list, thread), phase);
  const completed = messages.find(
    (message) =>
      message.role === "assistant" && message.author?.id === "agent:codex" && message.status === "complete",
  );
  const answer = completed?.parts
    .filter((part) => part.type === "text")
    .map((part) => part.text)
    .join("")
    .trim();
  check(answer, "Codex completed without an assistant reply");
  // Only print the requested marker, even if Codex added other text.
  console.log(answer.includes(reply) ? reply : "Codex returned a completed assistant reply");
}

async function receive(client, scratch) {
  phase = "wait for Windows test thread";
  const threads = await watchQuery(client, chat.threads.list, {}, cleanup).until(
    phase,
    (rows) => rows.some((row) => row.title === title),
    360_000,
  );
  const thread = { threadId: threads.find((row) => row.title === title)._id };
  phase = "wait for Windows to record the Git base";
  const base = await watchQuery(client, sync.bases.get, thread, cleanup).until(
    phase,
    (value) => value?.kind === "remote",
    60_000,
  );
  check(base.remote === remote && base.branch === `live-check/${run}`, "unexpected Git base");
  phase = "create member B's Mac copy";
  const copy = ok(await call(client, sync.copies.get, thread, phase, 90_000), (value) =>
    Boolean(value?.path && value.version === 0 && !value.adopted),
  );
  const folder = await realpath(copy.path);
  const path = relative(scratch, folder);
  check(path && !isAbsolute(path) && !path.startsWith(".."), "copy is outside the disposable directory");
  check(
    git(["rev-parse", "HEAD"], folder) === base.commit && (await textAt(folder)) === initial,
    "member B's copy did not start at the Git base",
  );
  console.log("Mac created member B's copy at version 0");
  phase = "wait for the Windows version";
  await watchQuery(client, sync.versions.newest, thread, cleanup).until(
    phase,
    (value) => value?.number === 1,
    240_000,
  );
  phase = "apply the Windows version to member B's copy";
  ok(await call(client, sync.versions.catchUp, thread, phase), (value) => value?.version === 1);
  check((await textAt(folder)) === edited, "the Mac copy did not receive the Windows edit");
  const reached = await within(client.query(sync.copies.mine, thread), "check the Mac copy version");
  check(reached?.version === 1, "the server did not register the Mac copy at version 1");
  await within(client.mutation(chat.messages.post, { ...thread, text: ack }), "confirm the sync to Windows");
  console.log(ack);
}

try {
  check(process.env.GITHUB_ACTIONS === "true", "run this check in GitHub Actions");
  check(
    (windows && process.platform === "win32") || (role === "mac" && process.platform === "darwin"),
    "wrong runner platform",
  );
  check(/^\d+-\d+$/.test(run) && binary && process.env.RUNNER_TEMP, "missing run configuration");
  check(
    origin === "https://tokamaq.pixelscortex.com" && usernameOrEmail && password,
    "missing live credentials or unexpected origin",
  );
  phase = "check sign-in service";
  await http(origin, "/auth/methods");
  phase = "sign in once";
  const signedIn = await http(origin, "/auth/sign-in", undefined, {
    method: "basic-auth",
    fields: { usernameOrEmail, password },
    deviceName: `${title} ${role}`,
  });
  const { key, device } = await signedIn.json();
  mask(key);
  check(typeof device?.id === "string" && device.name === `${title} ${role}`, "unexpected sign-in device");
  cleanup.push(async () => {
    if (serverUnavailable) return;
    await http(origin, `/devices/${encodeURIComponent(device.id)}/revoke`, key, {});
    console.log("Test device revoked");
  });
  console.log("Test device issued");
  phase = "load the server's plugin catalog";
  const catalog = await (await http(origin, "/plugins", key)).json();
  phase = "start the installed Runner";
  const scratch = await realpath(await mkdtemp(join(process.env.RUNNER_TEMP, "tokamaq-live-")));
  cleanup.push(() => cleanScratch(scratch));
  const home = join(scratch, "home");
  const plugins = join(scratch, "plugins");
  await mkdir(home);
  await mkdir(plugins);
  const local = await startRunner({
    binary,
    plugins,
    directory: join(scratch, "runner"),
    env: { HOME: home, USERPROFILE: home, CODEX_HOME: join(home, "codex") },
    quiet: true,
  });
  cleanup.push(local.stop);
  mask(local.endpoint.token);
  phase = "install matching plugins on loopback";
  await install(local.endpoint, catalog);
  phase = "attach the installed Runner to the team server";
  await local.setRemote({ origin, key });
  console.log("Runner attached to team server");
  const client = await connect(origin.replace(/^https:/, "wss:") + "/ws", { token: key, cleanup });
  if (windows) await send(client, join(scratch, "fixture"), device);
  else await receive(client, scratch);
} catch (error) {
  // Provider results, process output and server error bodies may carry secrets.
  const reason =
    error instanceof CheckError
      ? error.message
      : error?.name === "TimeoutError" || error?.message?.startsWith("timeout: ")
        ? "timed out"
        : "request or process failed";
  console.error(`${phase}: ${reason}`);
  failed = true;
} finally {
  for (const dispose of cleanup.reverse()) {
    try {
      await dispose();
    } catch (error) {
      console.error(`Cleanup failed${error instanceof CheckError ? `: ${error.message}` : ""}`);
      failed = true;
    }
  }
  if (serverUnavailable) console.error("Team server returned 503; server cleanup skipped");
  if (failed) process.exitCode = 1;
}
