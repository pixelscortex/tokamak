const defaultPartSize = 8 * 1024 * 1024;
const maxAttempts = 5;

export interface SendFileOptions {
  onProgress?: (sent: number, total: number) => void;
  signal?: AbortSignal;
  /** Advanced: maximum bytes per request. Defaults to 8 MiB. */
  partSize?: number;
  /** Advanced: initial retry delay in milliseconds, doubled on each retry. */
  retryDelayMs?: number;
}

export class UploadHttpError extends Error {
  constructor(
    readonly status: number,
    message: string,
  ) {
    super(message ? `Upload HTTP ${status}: ${message}` : `Upload HTTP ${status}`);
    this.name = "UploadHttpError";
  }
}

let connection: { origin: string } | undefined;

/** The window host supplies the same HTTP origin it uses for plugin assets. */
export function __bindUploadOrigin(http: string): () => void {
  const binding = { origin: new URL(http).origin };
  connection = binding;
  return () => {
    if (connection === binding) connection = undefined;
  };
}

export async function sendFile(
  url: string,
  blob: Blob,
  { onProgress, signal, partSize = defaultPartSize, retryDelayMs = 250 }: SendFileOptions = {},
): Promise<{ id: string }> {
  signal?.throwIfAborted();
  if (!Number.isSafeInteger(partSize) || partSize <= 0) throw new RangeError("Invalid upload part size");
  const target = new URL(url, connection?.origin);
  const firstHeaders = uploadHeaders(blob);

  let offset = 0;
  let started = false;
  let end = Math.min(partSize, blob.size);
  let attempts = 0;
  let needsOffset = false;
  let handledConflict = false;

  function confirm(next: number) {
    if (next !== offset) {
      offset = next;
      onProgress?.(offset, blob.size);
    }
    if (offset >= end && offset < blob.size) {
      end = Math.min(offset + partSize, blob.size);
      attempts = 0;
      handledConflict = false;
    }
  }

  for (;;) {
    signal?.throwIfAborted();
    const method: "HEAD" | "PATCH" | "POST" = needsOffset ? "HEAD" : started ? "PATCH" : "POST";
    const response = await uploadRequest(target, {
      method,
      signal,
      ...(method === "HEAD"
        ? { cache: "no-store" }
        : {
            headers: method === "POST" ? firstHeaders : { "Upload-Offset": String(offset) },
            body: blob.slice(offset, end),
          }),
    });

    if ("error" in response || response.status >= 500) {
      if (++attempts >= maxAttempts) {
        throw "error" in response ? response.error : await httpError(response, signal);
      }
      if (!("error" in response)) await response.body?.cancel().catch(() => {});
      await wait(retryDelayMs * 2 ** (attempts - 1), signal);
      needsOffset = true;
      continue;
    }

    if (response.status === 409 && method !== "HEAD" && !handledConflict && ++attempts < maxAttempts) {
      handledConflict = true;
      needsOffset = true;
      continue;
    }
    if (!response.ok) throw await httpError(response, signal);

    if (response.status === 200 && method !== "HEAD") {
      const result = await uploadResult(response);
      signal?.throwIfAborted();
      if (!blob.size || offset !== blob.size) onProgress?.(blob.size, blob.size);
      return result;
    }

    const next = uploadOffset(response, method === "HEAD" ? offset : offset + 1, blob.size);
    // A HEAD on an unopened upload has offset 0 and no length. A started
    // upload may also have offset 0 if the first connection dropped early.
    started = method !== "HEAD" || next > 0 || response.headers.has("Upload-Length");
    needsOffset = false;
    confirm(next);
  }
}

function uploadHeaders(blob: Blob): Record<string, string> {
  // Declare the length even for one part, so an interrupted POST is resumable.
  const headers: Record<string, string> = { "Upload-Length": String(blob.size) };
  if (blob.type) headers["Content-Type"] = blob.type;
  if (typeof File !== "undefined" && blob instanceof File) {
    // Keep common names readable. The server stores the fallback header as sent.
    headers["X-File-Name"] =
      /^[ -~]+$/.test(blob.name) && blob.name === blob.name.trim()
        ? blob.name
        : encodeURIComponent(blob.name);
  }
  return headers;
}

async function uploadRequest(target: URL, init: RequestInit): Promise<Response | { error: unknown }> {
  try {
    return await fetch(target, init);
  } catch (error) {
    init.signal?.throwIfAborted();
    return { error };
  }
}

function uploadOffset(response: Response, min: number, max: number): number {
  const header = response.headers.get("Upload-Offset");
  const offset = Number(header);
  if (response.status !== 204 || !header || !/^\d+$/.test(header) || offset < min || offset > max) {
    throw new Error("Invalid upload offset");
  }
  return offset;
}

async function uploadResult(response: Response): Promise<{ id: string }> {
  const result: unknown = await response.json();
  if (
    typeof result !== "object" ||
    !result ||
    !("id" in result) ||
    typeof result.id !== "string" ||
    !result.id
  ) {
    throw new Error("Upload response did not contain a file ID");
  }
  return { id: result.id };
}

async function httpError(response: Response, signal?: AbortSignal): Promise<UploadHttpError> {
  const body = await response.text().catch(() => "");
  signal?.throwIfAborted();
  return new UploadHttpError(response.status, body.trim() || response.statusText);
}

function wait(ms: number, signal?: AbortSignal): Promise<void> {
  signal?.throwIfAborted();
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", abort);
      resolve();
    }, ms);
    function abort() {
      clearTimeout(timer);
      reject(signal?.reason);
    }
    signal?.addEventListener("abort", abort, { once: true });
  });
}
