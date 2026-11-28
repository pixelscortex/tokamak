import assert from "node:assert/strict";
import { __bindUploadOrigin, sendFile } from "../../sdk/send-file.ts";

const [, , origin, url] = process.argv;
const disconnect = __bindUploadOrigin(origin);
try {
  const bytes = Uint8Array.from([0x89, ...new TextEncoder().encode("PNG\r\n\x1a\nfile bytes")]);
  const file = new File([bytes], "kira.png", { type: "image/png" });
  const progress = [];
  const { id } = await sendFile(url, file, {
    partSize: 5,
    onProgress: (sent, total) => progress.push([sent, total]),
    signal: AbortSignal.timeout(10_000),
  });
  assert.deepEqual(
    progress,
    [5, 10, 15, bytes.length].map((sent) => [sent, bytes.length]),
  );
  const download = await fetch(new URL(`/storage/files/${id}`, origin));
  assert.equal(download.status, 200);
  assert.deepEqual(new Uint8Array(await download.arrayBuffer()), bytes);
  console.log(id);
} finally {
  disconnect();
}
