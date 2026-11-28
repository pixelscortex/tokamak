import { afterEach, expect, test } from "bun:test";
import { createServer } from "node:http";
import { __bindUploadOrigin, sendFile } from "../send-file.ts";

const cleanups = [];
afterEach(() => {
  while (cleanups.length) cleanups.pop()();
});

async function fixture({ fail, size = 8 } = {}) {
  const requests = [];
  let bytes = "";
  let length;
  const server = createServer(async (request, response) => {
    const { method, headers } = request;
    requests.push([method, headers["upload-offset"]]);
    const reportOffset = (status) => {
      response.setHeader("Upload-Offset", String(bytes.length));
      if (length !== undefined) response.setHeader("Upload-Length", String(length));
      response.writeHead(status).end();
    };
    if (method === "HEAD") return reportOffset(204);
    if (await fail?.({ request, response, requests, reportOffset, append: (part) => (bytes += part) }))
      return;
    if (method === "POST") length = Number(headers["upload-length"] ?? headers["content-length"]);
    if (method === "PATCH" && headers["upload-offset"] !== String(bytes.length)) return reportOffset(409);
    for await (const chunk of request) bytes += chunk.toString();
    if (bytes.length !== size) return reportOffset(204);
    response.writeHead(200, { "Content-Type": "application/json" }).end(JSON.stringify({ id: "file" }));
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  cleanups.push(() => {
    server.close();
    server.closeAllConnections();
  });
  const origin = `http://127.0.0.1:${server.address().port}`;
  return { origin, url: origin + "/storage/uploads/token", requests, bytes: () => bytes };
}

const body = () => new Blob(["abcdefgh"]);

test("one POST at the part size uses the connected origin and sends file metadata", async () => {
  let receivedHeaders;
  const { origin, requests, bytes } = await fixture({
    fail: ({ request }) => {
      receivedHeaders = request.headers;
    },
  });
  cleanups.push(__bindUploadOrigin(origin));
  const file = new File(["abcdefgh"], "café.txt", { type: "text/plain" });
  expect(await sendFile("/storage/uploads/token", file, { partSize: 8 })).toEqual({ id: "file" });
  expect(requests).toEqual([["POST", undefined]]);
  expect(receivedHeaders["content-type"]).toBe(file.type);
  expect(receivedHeaders["x-file-name"]).toBe("caf%C3%A9.txt");
  expect(bytes()).toBe("abcdefgh");
});

test("sends several parts and reports only confirmed bytes", async () => {
  const { url, requests, bytes } = await fixture();
  const progress = [];
  expect(await sendFile(url, body(), { partSize: 3, onProgress: (...args) => progress.push(args) })).toEqual({
    id: "file",
  });
  expect(requests).toEqual([
    ["POST", undefined],
    ["PATCH", "3"],
    ["PATCH", "6"],
  ]);
  expect(progress).toEqual([
    [3, 8],
    [6, 8],
    [8, 8],
  ]);
  expect(bytes()).toBe("abcdefgh");
});

test("a dropped mid-part connection resumes from the persisted byte", async () => {
  const { url, requests, bytes } = await fixture({
    fail: async ({ request, requests, append }) => {
      if (requests.length !== 2) return false;
      await new Promise((resolve) =>
        request.once("data", (chunk) => {
          append(chunk.subarray(0, 1).toString());
          request.socket.destroy();
          resolve();
        }),
      );
      return true;
    },
  });
  const progress = [];
  expect(
    await sendFile(url, body(), {
      partSize: 3,
      retryDelayMs: 1,
      onProgress: (...args) => progress.push(args),
    }),
  ).toEqual({ id: "file" });
  expect(requests).toEqual([
    ["POST", undefined],
    ["PATCH", "3"],
    ["HEAD", undefined],
    ["PATCH", "4"],
    ["PATCH", "6"],
  ]);
  expect(progress).toEqual([
    [3, 8],
    [4, 8],
    [6, 8],
    [8, 8],
  ]);
  expect(bytes()).toBe("abcdefgh");
});

test("a 409 re-reads and uses the server offset", async () => {
  const { url, requests, bytes } = await fixture({
    fail: ({ requests, reportOffset, append }) => {
      if (requests.length !== 2) return false;
      append("d");
      reportOffset(409);
      return true;
    },
  });
  expect(await sendFile(url, body(), { partSize: 3 })).toEqual({ id: "file" });
  expect(requests.slice(1, 4)).toEqual([
    ["PATCH", "3"],
    ["HEAD", undefined],
    ["PATCH", "4"],
  ]);
  expect(bytes()).toBe("abcdefgh");
});

test("an exhausted 5xx stops after five attempts, consulting HEAD before every retry", async () => {
  const { url, requests } = await fixture({
    fail: ({ response }) => {
      response.writeHead(503).end("unavailable");
      return true;
    },
  });
  await expect(sendFile(url, body(), { retryDelayMs: 1 })).rejects.toMatchObject({
    status: 503,
    message: "Upload HTTP 503: unavailable",
  });
  expect(requests.map(([method]) => method)).toEqual([
    "POST",
    "HEAD",
    "POST",
    "HEAD",
    "POST",
    "HEAD",
    "POST",
    "HEAD",
    "POST",
  ]);
});

test("413 carries status and the server message without retrying", async () => {
  const { url, requests } = await fixture({
    fail: ({ response }) => {
      response.writeHead(413).end("file too large");
      return true;
    },
  });
  await expect(sendFile(url, body())).rejects.toMatchObject({
    status: 413,
    message: "Upload HTTP 413: file too large",
  });
  expect(requests).toEqual([["POST", undefined]]);
});

test("aborts the in-flight request", async () => {
  const { promise: started, resolve: markStarted } = Promise.withResolvers();
  const { url, requests } = await fixture({
    fail: ({ response }) => {
      response.flushHeaders();
      markStarted();
      return true;
    },
  });
  const controller = new AbortController();
  const sent = sendFile(url, body(), { signal: controller.signal });
  await started;
  controller.abort();
  await expect(sent).rejects.toMatchObject({ name: "AbortError" });
  expect(requests).toEqual([["POST", undefined]]);
});
