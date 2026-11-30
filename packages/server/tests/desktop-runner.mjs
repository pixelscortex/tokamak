import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { cp, mkdir } from "node:fs/promises";
import { join } from "node:path";
import {
  build,
  connect,
  copySource,
  startRunner,
  startServer,
  within,
  workspace,
} from "../../../e2e/fake-agent/harness.mjs";
import { cleanScratch } from "../../runner/tests/support/scratch.mjs";
import { stageServerPlugin } from "../../build/src/stage-server-plugin.ts";
import { authCaller, createApi } from "../../sdk/src/index.ts";
import { installSignInFixture, signInMember, signInMethod } from "./sign-in-fixture.mjs";

const [server, runner, mode] = process.argv.slice(2);
const scratch = execFileSync("mktemp", ["-d"], { encoding: "utf8" }).trim();
const plugins = join(scratch, "plugins");
const ownerToken = "desktop-runner-test-owner-bootstrap-key";
const cleanup = [];
const servers = [];
const id = "fixture-runner-routing";
const api = createApi(id).probe;
const blocked = "Connect a machine to use this profile.";
const noMachine = { failed: true, kind: "noMachine", data: null };

try {
  for (const fixture of ["runner-routing", "desktop-profile"]) {
    const name = `fixture-${fixture}`;
    const source = join(scratch, "sources", name);
    await copySource(join(import.meta.dir, "fixtures", fixture), source, join(workspace, "app/node_modules"));
    build(source);
    await cp(join(source, "dist"), join(plugins, name), { recursive: true });
  }
  await installSignInFixture(plugins);
  let serverPlugins = plugins;
  if (mode === "--server-build") {
    serverPlugins = join(scratch, "server-plugins");
    for (const plugin of [id, "fixture-desktop-profile", signInMethod]) {
      await stageServerPlugin(join(plugins, plugin), join(serverPlugins, plugin));
    }
  }
  const home = join(scratch, "home");
  await mkdir(home);
  const env = { HOME: home, TOKAMAQ_APP_DATA_DIR: join(scratch, "app-data") };
  const address = await startServer({
    binary: server,
    dir: join(scratch, "server"),
    pluginsDir: serverPlugins,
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
    env: {
      ...env,
      ...(mode === "--server-build" && { TOKAMAQ_PLUGIN_HOST: process.env.TOKAMAQ_TEST_RUNNER_HOST }),
    },
  });
  cleanup.push(local.stop);
  const member = await signInMember(address, ownerToken, "FirstMember");
  const other = await signInMember(address, ownerToken, "SecondMember");
  const signedOut = Promise.withResolvers();
  const window = await connect(address, {
    token: member.key,
    launch: local.launch,
    cleanup,
    onClose: signedOut.resolve,
  });
  const second = await connect(address, { token: other.key, launch: local.launch, cleanup });
  const secondBrowser = await connect(address, { token: other.key, cleanup });
  const firstBrowser = await connect(address, { token: member.key, cleanup });
  const caller = await window.query(authCaller, {});
  const expected = `${caller.user.id}/${caller.device.id}`;
  const origin = new URL(address.replace(/^ws:/, "http:")).origin;
  const target = { origin, key: member.key };

  assert.equal(await window.action(api.turn, {}), blocked, "the window route blocks the private hook");
  await local.setRemote(target);
  assert.equal(await window.action(api.turn, {}), expected);
  assert.equal(await second.action(api.turn, {}), blocked);
  assert.deepEqual(await secondBrowser.action(api.turn, {}), noMachine);

  await local.setRemote(null);
  await within(
    (async () => {
      while (true) {
        const result = await firstBrowser.action(api.turn, {});
        if (result?.kind === "noMachine") return;
        await Bun.sleep(20);
      }
    })(),
    "desktop disconnect",
    5000,
  );
  assert.equal(await window.action(api.turn, {}), blocked);

  await local.setRemote(target);
  assert.equal(await window.action(api.turn, {}), expected);
  const revoke = await fetch(new URL(`/devices/${caller.device.id}/revoke`, origin), {
    method: "POST",
    headers: { Authorization: `Bearer ${member.key}` },
  });
  assert.ok(revoke.ok, "a member can sign out their own device");
  assert.equal((await within(signedOut.promise, "window sign-out")).code, 4001);
  assert.equal(
    (
      await fetch(new URL("/plugins", origin), {
        headers: { Authorization: `Bearer ${member.key}` },
      })
    ).status,
    401,
  );
  const embedded = await connect(local.endpoint.ws, { token: local.endpoint.token, cleanup });
  assert.ok((await embedded.query(authCaller, {})).device, "sign-out leaves the embedded Runner up");
} finally {
  for (const stop of cleanup.reverse()) await stop();
  for (const child of servers) {
    child.kill("SIGTERM");
    await within(child.exited, "shared server shutdown");
  }
  await cleanScratch(scratch);
}
