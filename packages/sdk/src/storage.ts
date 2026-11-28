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

export interface StorageWriter extends StorageReader {
  upload(field: string, options?: { path?: string; name?: string }): Promise<{ url: string }>;
  delete(id: string): Promise<void>;
}

export function createStorage(host: HostBridge, writable: boolean): StorageReader {
  const storage: StorageWriter = {
    get: (id) => callHost(host, "storage.get", { id }),
    byPath: (path) => callHost(host, "storage.byPath", { path }),
    list: ({ prefix } = {}) => callHost(host, "storage.list", prefix === undefined ? {} : { prefix }),
    url: (id) => callHost(host, "storage.url", { id }),
    async upload(field, { path, name } = {}) {
      if (!writable) throw new Error("storage.upload is only available in mutations");
      return callHost(host, "storage.upload", {
        field,
        ...(path === undefined ? {} : { path }),
        ...(name === undefined ? {} : { name }),
      });
    },
    async delete(id) {
      if (!writable) throw new Error("storage.delete is only available in mutations");
      await callHost(host, "storage.delete", { id });
    },
  };
  return Object.freeze(storage);
}
