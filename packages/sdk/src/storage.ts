import { callHost, type HostBridge, type HostOperations } from "./host";

export interface FileRecord {
  id: string;
  size: number;
  type: string;
  name: string | null;
  path: string | null;
  sha256: string;
  field: string;
  createdAt: number;
}

export interface StorageReader {
  get(id: string): Promise<FileRecord | null>;
  byPath(path: string): Promise<FileRecord | null>;
  list(options?: HostOperations["storage.list"]["args"]): Promise<FileRecord[]>;
  url(id: string): Promise<string | null>;
}

interface StorageUploadOptions {
  path?: string;
  name?: string;
}

interface StorageUploader extends StorageReader {
  upload(field: string, options?: StorageUploadOptions): Promise<{ url: string }>;
}

export interface StorageWriter extends StorageUploader {
  delete(id: string): Promise<void>;
}

export interface ActionStorage extends StorageUploader {
  bytes(id: string): Promise<Uint8Array>;
  text(id: string): Promise<string>;
  store(
    data: Uint8Array | string,
    field: string,
    options?: StorageUploadOptions & { type?: string },
  ): Promise<string>;
}

const CHUNK_SIZE = 128 * 1024;
const CONTENT_LIMIT = 32 * 1024 * 1024;
const hexBytes = Array.from({ length: 256 }, (_, byte) => byte.toString(16).padStart(2, "0"));

// These built-ins are available in server actions. The SDK itself also builds
// without the optional web declarations.
const web = globalThis as typeof globalThis & {
  TextEncoder: new () => { encode(text: string): Uint8Array };
  TextDecoder: new () => { decode(bytes: Uint8Array): string };
};

type Mode = "query" | "mutation" | "action" | "caller";

export function createStorage(host: HostBridge, mode: "action"): ActionStorage;
export function createStorage(host: HostBridge, mode: "mutation"): StorageWriter;
export function createStorage(host: HostBridge, mode: "query" | "mutation" | "caller"): StorageReader;
export function createStorage(host: HostBridge, mode: Mode): StorageReader | ActionStorage {
  function available(operation: string) {
    if (mode === "caller") throw new Error(`storage.${operation} is only available beside the server`);
  }
  function actionOnly(operation: string) {
    if (mode !== "action")
      throw new Error(`storage.${operation} is only available in server and HTTP actions`);
  }

  const storage: StorageWriter & ActionStorage = {
    async get(id) {
      available("get");
      return callHost(host, "storage.get", { id });
    },
    async byPath(path) {
      available("byPath");
      return callHost(host, "storage.byPath", { path });
    },
    async list({ prefix } = {}) {
      available("list");
      return callHost(host, "storage.list", prefix === undefined ? {} : { prefix });
    },
    async url(id) {
      available("url");
      return callHost(host, "storage.url", { id });
    },
    async upload(field, { path, name } = {}) {
      available("upload");
      if (mode === "query") throw new Error("storage.upload is only available in mutations");
      return callHost(host, "storage.upload", {
        field,
        ...(path === undefined ? {} : { path }),
        ...(name === undefined ? {} : { name }),
      });
    },
    async delete(id) {
      if (mode !== "mutation") throw new Error("storage.delete is only available in mutations");
      await callHost(host, "storage.delete", { id });
    },
    async bytes(id) {
      actionOnly("bytes");
      return readContents(host, id);
    },
    async text(id) {
      actionOnly("text");
      return new web.TextDecoder().decode(await readContents(host, id));
    },
    async store(data, field, options = {}) {
      actionOnly("store");
      return storeContents(host, data, field, options);
    },
  };
  return Object.freeze(storage);
}

async function readContents(host: HostBridge, id: string): Promise<Uint8Array> {
  const first = await callHost(host, "storage.readChunk", { id, offset: 0 });
  checkLimit(first.size);
  const result = new Uint8Array(first.size);
  let chunk = first.chunk;
  for (let offset = 0; offset < result.length;) {
    if (chunk.length === 0 || chunk.length % 2 !== 0 || chunk.length / 2 > result.length - offset) {
      throw new Error("Invalid storage read chunk length");
    }
    for (let index = 0; index < chunk.length; index += 2) {
      result[offset++] = Number.parseInt(chunk.slice(index, index + 2), 16);
    }
    if (offset < result.length) {
      chunk = (await callHost(host, "storage.readChunk", { id, offset })).chunk;
    }
  }
  return result;
}

async function storeContents(
  host: HostBridge,
  data: Uint8Array | string,
  field: string,
  { path, name, type }: StorageUploadOptions & { type?: string },
) {
  const [parts, length] = partsOf(data);
  const upload = await callHost(host, "storage.beginStore", {
    field,
    length,
    ...(path === undefined ? {} : { path }),
    ...(name === undefined ? {} : { name }),
    ...(type === undefined ? {} : { type }),
  });
  try {
    for (const part of parts) {
      for (let offset = 0; offset < part.length; offset += CHUNK_SIZE) {
        const bytes = part.subarray(offset, offset + CHUNK_SIZE);
        const hex = Array.from(bytes, (byte) => hexBytes[byte]).join("");
        await callHost(host, "storage.appendStore", { upload, chunk: hex });
      }
    }
    return await callHost(host, "storage.finishStore", { upload });
  } catch (error) {
    await callHost(host, "storage.abortStore", { upload }).catch(() => {});
    throw error;
  }
}

function checkLimit(size: number) {
  if (size > CONTENT_LIMIT) {
    throw new Error(
      "storage contents are limited to 32 MiB; use the upload URL and the download link for bigger files",
    );
  }
}

function partsOf(data: Uint8Array | string): [Uint8Array[], number] {
  if (data instanceof Uint8Array) {
    checkLimit(data.byteLength);
    return [[data], data.byteLength];
  }
  if (typeof data !== "string") throw new TypeError("storage.store expects a Uint8Array or string");
  checkLimit(data.length);
  const encoder = new web.TextEncoder();
  const parts: Uint8Array[] = [];
  let length = 0;
  for (let start = 0; start < data.length;) {
    let end = Math.min(start + 16 * 1024, data.length);
    // A UTF-16 surrogate pair becomes one UTF-8 code point.
    const tail = data.charCodeAt(end - 1);
    if (end < data.length && tail >= 0xd800 && tail <= 0xdbff) end--;
    const bytes = encoder.encode(data.slice(start, end));
    length += bytes.byteLength;
    checkLimit(length);
    parts.push(bytes);
    start = end;
  }
  return [parts, length];
}
