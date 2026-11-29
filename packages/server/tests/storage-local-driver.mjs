import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import { cp, mkdir, open, readdir, readFile, stat, writeFile } from "node:fs/promises";
import { createConnection, createServer } from "node:net";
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
import { createApi, functionName } from "../../sdk/src/index.ts";

const [server, runner, scratch] = process.argv.slice(2);
const ownerToken = "local-storage-test-owner-bootstrap-key";
const plugin = "fixture-storage-local";
const foreignPlugin = "fixture-storage-foreign";
const api = createApi(plugin).files;
const plugins = join(scratch, "plugins");
const home = join(scratch, "home");
const cleanup = [];
const servers = [];
const env = {
  HOME: home,
  TOKAMAQ_APP_DATA_DIR: join(scratch, "app-data"),
  TOKAMAQ_PLUGIN_HOST: process.env.TOKAMAQ_TEST_PLUGIN_HOST,
};

async function fixture(id) {
  const source = join(scratch, id);
  await copySource(
    join(import.meta.dir, "fixtures/storage-local"),
    source,
    join(workspace, "app/node_modules"),
  );
  if (id !== plugin) {
    const config = join(source, "plugin.ts");
    await writeFile(config, (await readFile(config, "utf8")).replace(plugin, id));
  }
  build(source);
  await cp(join(source, "dist"), join(plugins, id), { recursive: true });
}

async function issue(address, deviceName) {
  const response = await fetch(new URL("/auth/owner", address.replace("ws:", "http:")), {
    method: "POST",
    headers: { Authorization: `Bearer ${ownerToken}`, "Content-Type": "application/json" },
    body: JSON.stringify({ deviceName }),
  });
  assert.equal(response.status, 200, await response.clone().text());
  return (await response.json()).key;
}

async function hash(path) {
  const digest = createHash("sha256");
  for await (const chunk of createReadStream(path)) digest.update(chunk);
  return digest.digest("hex");
}

function call(client, ref, args) {
  return within(client.action(ref, args), ref[functionName], 60_000);
}

async function roundTrip(client, source, label) {
  const path = `threads/t1/${label}.pack`;
  const destination = join(scratch, `${label}.pack`);
  const id = await call(client, api.upload, { localPath: source, field: "packs.file", path });
  assert.match(id, /^[0-9a-f]{32}$/);
  const info = await call(client, api.metadata, { id, path });
  assert.equal(info.file.id, id);
  assert.equal(info.file.path, path);
  assert.equal(info.file.name, source.split("/").at(-1));
  assert.equal(info.file.size, (await stat(source)).size);
  assert.equal(info.file.sha256, await hash(source));
  assert.deepEqual(info.atPath, info.file);
  assert.ok(info.list.some((file) => file.id === id));
  assert.ok(info.url.endsWith(`/storage/files/${id}`));
  await call(client, api.download, { id, localPath: destination });
  assert.equal((await stat(destination)).size, info.file.size);
  assert.equal(await hash(destination), info.file.sha256);
  assert.match((await call(client, api.open, {})).url, /^\/storage\/uploads\/[0-9a-f]{32}$/);
  console.log(`${label}: ${info.file.size} bytes, hash verified`);
  return id;
}

async function interruptionProxy(address) {
  const target = new URL(address);
  const peers = new Set();
  const seen = {
    cutUpload: false,
    uploadHead: false,
    patch: 0,
    cutDownload: false,
    range: 0,
    lostReceipt: false,
  };
  const cutoff = 128 * 1024;
  let loseNextReceipt = false;
  const proxy = createServer((downstream) => {
    const upstream = createConnection({ host: target.hostname, port: Number(target.port) });
    peers.add(downstream);
    const destroy = () => {
      peers.delete(downstream);
      downstream.destroy();
      upstream.destroy();
    };
    downstream.on("error", destroy);
    upstream.on("error", destroy);
    downstream.on("close", destroy);

    readHeaders(downstream, (headers, rest) => {
      const [method, path] = headers.toString().split(" ");
      if (!path.startsWith("/storage/")) {
        upstream.write(headers);
        upstream.write(rest);
        downstream.pipe(upstream);
        upstream.pipe(downstream);
        return;
      }
      // One request per test connection makes each injected fault unambiguous.
      const text = headers.toString().replace(/\r\nconnection:[^\r]*\r\n/gi, "\r\n");
      upstream.write(text.replace(/\r\n\r\n$/, "\r\nConnection: close\r\n\r\n"));
      if (method === "PATCH" && !seen.cutUpload) {
        seen.cutUpload = true;
        forwardPrefix(downstream, upstream, rest, cutoff);
        upstream.on("end", () => downstream.destroy());
        upstream.resume();
        return;
      }

      upstream.write(rest);
      downstream.pipe(upstream);
      if (method === "HEAD") seen.uploadHead = true;
      if (method === "PATCH" && seen.patch === 0)
        seen.patch = Number(/\r\nupload-offset: (\d+)/i.exec(text)?.[1]);
      if (method === "PATCH" && loseNextReceipt) {
        loseNextReceipt = false;
        readHeaders(upstream, (reply) => {
          seen.lostReceipt = reply.toString().startsWith("HTTP/1.1 200");
          destroy();
        });
      } else if (method === "GET" && !seen.cutDownload) {
        seen.cutDownload = true;
        readHeaders(upstream, (reply, body) => {
          downstream.write(reply);
          forwardPrefix(upstream, downstream, body, cutoff);
        });
      } else {
        if (method === "GET" && seen.range === 0)
          seen.range = Number(/\r\nrange: bytes=(\d+)-/i.exec(text)?.[1]);
        upstream.pipe(downstream);
      }
    });
  });
  await new Promise((resolve) => proxy.listen(0, "127.0.0.1", resolve));
  cleanup.push(() => {
    for (const peer of peers) peer.destroy();
    proxy.close();
  });
  return {
    origin: `http://127.0.0.1:${proxy.address().port}`,
    seen,
    loseReceipt: () => {
      loseNextReceipt = true;
    },
  };
}

function readHeaders(socket, parse) {
  let prefix = Buffer.alloc(0);
  const receive = (chunk) => {
    prefix = Buffer.concat([prefix, chunk]);
    const end = prefix.indexOf("\r\n\r\n") + 4;
    if (end === 3) return;
    socket.off("data", receive);
    parse(prefix.subarray(0, end), prefix.subarray(end));
  };
  socket.on("data", receive);
}

function forwardPrefix(input, output, rest, remaining) {
  const receive = (chunk) => {
    if (chunk.length >= remaining) {
      input.off("data", receive);
      output.end(chunk.subarray(0, remaining));
    } else {
      output.write(chunk);
      remaining -= chunk.length;
    }
  };
  input.on("data", receive);
  receive(rest);
}

try {
  await mkdir(home);
  await fixture(plugin);
  await fixture(foreignPlugin);
  const desktopDir = join(scratch, "desktop");
  const desktop = await startRunner({ binary: runner, plugins, directory: desktopDir, env });
  cleanup.push(desktop.stop);
  const embedded = await connect(desktop.endpoint.ws, { token: desktop.endpoint.token, cleanup });
  const small = join(scratch, "source.pack");
  const large = join(scratch, "large.pack");
  const text = join(scratch, "allowed.txt");
  await writeFile(small, "original file data\n");
  await writeFile(text, "plain text\n");
  // Write a distinct prefix and suffix around a sparse 64 MiB body.
  const file = await open(large, "w");
  try {
    await file.write("begin", 0);
    await file.write("end", 64 * 1024 * 1024 - 3);
  } finally {
    await file.close();
  }
  const id = await roundTrip(embedded, small, "embedded");
  assert.equal(await embedded.query(api.queryHasTransfer, {}), false);
  assert.equal(await embedded.mutation(api.mutationHasTransfer, {}), false);
  assert.equal(await embedded.action(api.serverHasTransfer, {}), false);
  assert.match(await call(embedded, api.upload, { localPath: text, field: "packs.text" }), /^[0-9a-f]{32}$/);
  for (const [localPath, field, rule] of [
    [small, "packs.text", /415.*does not accept this file type/],
    [large, "packs.text", /413.*size limit/],
    ["relative.pack", "packs.file", /absolute local path/],
    [join(scratch, "absent.pack"), "packs.file", /local upload file.*No such file/],
  ]) {
    await assert.rejects(call(embedded, api.upload, { localPath, field }), rule);
  }
  await assert.rejects(
    call(embedded, api.upload, { localPath: small, field: "packs.file", path: "threads/t1/embedded.pack" }),
    /already exists at that path/,
  );

  const folder = join(scratch, "downloads");
  await mkdir(folder);
  const destination = join(folder, "destination.pack");
  await assert.rejects(
    call(embedded, api.download, { id, localPath: "relative.pack" }),
    /absolute local path/,
  );
  await assert.rejects(
    call(embedded, api.download, { id, localPath: join(folder, "absent", "destination.pack") }),
    /destination folder/,
  );
  await assert.rejects(
    call(embedded, api.download, { id: "0".repeat(32), localPath: destination }),
    /file not found for this plugin/,
  );
  await assert.rejects(
    call(embedded, createApi(foreignPlugin).files.download, { id, localPath: destination }),
    /file not found for this plugin/,
  );

  const blob = join(desktopDir, "storage", "files", `${id}.blob`);
  await writeFile(blob, Buffer.alloc((await stat(small)).size, 42));
  await assert.rejects(call(embedded, api.download, { id, localPath: destination }), /SHA-256 mismatch/);
  assert.deepEqual(await readdir(folder), []);
  await writeFile(destination, "keep me");
  await assert.rejects(call(embedded, api.download, { id, localPath: destination }), /SHA-256 mismatch/);
  assert.equal(await readFile(destination, "utf8"), "keep me");
  assert.deepEqual(await readdir(folder), ["destination.pack"]);
  await writeFile(blob, "short");
  await assert.rejects(call(embedded, api.download, { id, localPath: destination }), /short read/);
  assert.equal(await readFile(destination, "utf8"), "keep me");
  assert.deepEqual(await readdir(folder), ["destination.pack"]);

  const shared = await startServer({
    binary: server,
    dir: join(scratch, "shared"),
    pluginsDir: plugins,
    shared: true,
    ownerToken,
    env,
    servers,
    cleanup,
  });
  const browserKey = await issue(shared, "test window");
  const window = await connect(shared, { token: browserKey, launch: desktop.launch, cleanup });
  const sharedId = await roundTrip(window, small, "window-routed");
  await assert.rejects(
    call(window, createApi(foreignPlugin).files.download, { id: sharedId, localPath: destination }),
    /file not found for this plugin/,
  );
  await assert.rejects(
    call(window, api.download, { id, localPath: destination }),
    /file not found for this plugin/,
  );

  const keyFile = join(scratch, "device-key");
  const machineKey = await issue(shared, "connected Runner");
  await writeFile(keyFile, machineKey + "\n", { mode: 0o600 });
  const proxy = await interruptionProxy(shared);
  const machine = Bun.spawn(
    [
      runner,
      "--server",
      proxy.origin,
      "--key-file",
      keyFile,
      "--data",
      join(scratch, "machine-data"),
      "--plugins",
      plugins,
    ],
    { env: { ...process.env, ...env }, stderr: "inherit", stdout: "inherit" },
  );
  servers.push(machine);
  const connected = await connect(shared, { token: machineKey, cleanup });
  let ready;
  const deadline = performance.now() + 10_000;
  do {
    ready = await call(connected, api.ready, {});
    if (ready !== true) await Bun.sleep(50);
  } while (ready !== true && performance.now() < deadline);
  assert.equal(ready, true, "connected Runner registered");
  await roundTrip(connected, large, "connected");
  assert.ok(proxy.seen.cutUpload && proxy.seen.uploadHead);
  assert.equal(proxy.seen.patch, 128 * 1024);
  assert.ok(proxy.seen.cutDownload);
  assert.equal(proxy.seen.range, 128 * 1024);
  proxy.loseReceipt();
  const recovered = await call(connected, api.upload, {
    localPath: small,
    field: "packs.file",
    path: "threads/t1/receipt.pack",
  });
  assert.match(recovered, /^[0-9a-f]{32}$/);
  assert.ok(proxy.seen.lostReceipt, "the proxy suppressed the successful HTTP response");
  console.log("Upload HEAD/PATCH, download Range, and lost completion response recovered.");
} finally {
  for (const stop of cleanup.reverse()) await stop();
  for (const process of servers.reverse()) {
    process.kill("SIGTERM");
    await within(process.exited, "server shutdown", 5000).catch(async () => {
      process.kill("SIGKILL");
      await process.exited;
    });
  }
}
