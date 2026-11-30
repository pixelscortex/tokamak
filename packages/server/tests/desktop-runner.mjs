import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { cp, mkdir } from "node:fs/promises";
import { join } from "node:path";
import {
  build,
  connect,
  copySource,
  post,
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
  const serverOptions = {
    binary: server,
    dir: join(scratch, "server"),
    pluginsDir: serverPlugins,
    shared: true,
    ownerToken,
    servers,
    cleanup,
    env,
  };
  const address = await startServer(serverOptions);
  const restartOptions = { ...serverOptions, listen: new URL(address).host };
  async function stopServer() {
    const child = servers.pop();
    child.kill("SIGTERM");
    await within(child.exited, "shared server shutdown");
  }

  const machineRevoked = Promise.withResolvers();
  const local = await startRunner({
    binary: runner,
    plugins,
    directory: join(scratch, "desktop"),
    onStderrLine(line) {
      if (line === "Desktop Runner connection stopped: Server revoked the device key") {
        machineRevoked.resolve();
      }
    },
    env: {
      ...env,
      ...(mode === "--server-build" && { TOKAMAQ_PLUGIN_HOST: process.env.TOKAMAQ_TEST_RUNNER_HOST }),
    },
  });
  cleanup.push(local.stop);
  const member = await signInMember(address, ownerToken, "FirstMember");
  const other = await signInMember(address, ownerToken, "SecondMember");
  const anotherDevice = await post(address, "/auth/sign-in", undefined, {
    method: signInMethod,
    deviceName: "Other device",
    fields: { usernameOrEmail: "FirstMember", password: "member's own password" },
  });
  const gate = Promise.withResolvers();
  const awaitingRegistration = Promise.withResolvers();
  const waitingWindow = await connect(address, {
    token: member.key,
    launch: local.launch,
    cleanup,
    waitForConnectedRunner: () => {
      awaitingRegistration.resolve();
      return gate.promise;
    },
  });
  const window = await connect(address, {
    token: member.key,
    launch: local.launch,
    cleanup,
  });
  const second = await connect(address, { token: other.key, launch: local.launch, cleanup });
  const secondBrowser = await connect(address, { token: other.key, cleanup });
  const sameMember = await connect(address, { token: anotherDevice.key, launch: local.launch, cleanup });
  const sameMemberBrowser = await connect(address, { token: anotherDevice.key, cleanup });
  const caller = await window.query(authCaller, {});
  const expected = `${caller.user.id}/${caller.device.id}`;
  const origin = new URL(address.replace(/^ws:/, "http:")).origin;
  const target = { origin, key: member.key };

  assert.equal(await window.action(api.turn, {}), blocked, "the window route blocks the private hook");
  const turn = waitingWindow.action(api.turn, {});
  await within(awaitingRegistration.promise, "turn waiting for the desktop Runner");
  assert.equal(await waitingWindow.action(api.publicAction, {}), "public", "server actions do not wait");
  await local.setRemote(target);
  gate.resolve(true);
  assert.equal(await turn, expected);
  assert.equal(await window.action(api.turn, {}), expected);
  const sameUser = await sameMember.query(authCaller, {});
  assert.equal(sameUser.user.id, caller.user.id);
  assert.notEqual(sameUser.device.id, caller.device.id);
  assert.equal(await sameMember.action(api.turn, {}), blocked);
  assert.deepEqual(await sameMemberBrowser.action(api.turn, {}), noMachine);
  assert.equal(await second.action(api.turn, {}), blocked);
  assert.deepEqual(await secondBrowser.action(api.turn, {}), noMachine);

  async function waitForTurn(client, expected, label) {
    const deadline = performance.now() + 10_000;
    let result;
    do {
      result = await client.action(api.turn, {});
      if (Bun.deepEquals(result, expected)) return;
      await Bun.sleep(20);
    } while (performance.now() < deadline);
    assert.deepEqual(result, expected, label);
  }

  await stopServer();
  assert.equal(await startServer(restartOptions), address);
  const recovered = await connect(address, { token: member.key, cleanup });
  await waitForTurn(recovered, expected, "the Runner reconnects after a server restart");

  await stopServer();
  await assert.rejects(connect(address, { token: member.key, cleanup }), /WebSocket failed/);
  await local.setRemote(null); // The shell's switch to This Mac must clear even after a failed window connection.
  assert.equal(await startServer(restartOptions), address);
  const detached = await connect(address, { token: member.key, cleanup });
  // Give a stale target time to retry rather than sampling only at startup.
  const quietUntil = performance.now() + 2_000;
  do {
    assert.deepEqual(await detached.action(api.turn, {}), noMachine);
    await Bun.sleep(50);
  } while (performance.now() < quietUntil);
  await local.setRemote(target);

  const signedOut = Promise.withResolvers();
  const attached = await connect(address, { token: member.key, cleanup, onClose: signedOut.resolve });
  assert.equal(await attached.action(api.turn, {}), expected);
  const revoke = await fetch(new URL(`/devices/${caller.device.id}/revoke`, origin), {
    method: "POST",
    headers: { Authorization: `Bearer ${member.key}` },
  });
  assert.ok(revoke.ok, "a member can sign out their own device");
  assert.equal((await within(signedOut.promise, "window sign-out")).code, 4001);
  // The server sends the machine's own 4001 only after dropping its registration.
  await within(machineRevoked.promise, "desktop Runner deregistration");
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
