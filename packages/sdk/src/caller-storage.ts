import { callHost, type HostBridge } from "./host";
import type { StorageReader } from "./storage";

type UploadOptions = { path?: string; name?: string };

export interface CallerStorage extends StorageReader {
  upload(field: string, options?: UploadOptions): Promise<{ url: string }>;
  uploadFile(localPath: string, field: string, options?: UploadOptions): Promise<string>;
  downloadTo(id: string, localPath: string): Promise<void>;
}

function uploadOptions({ path, name }: UploadOptions) {
  return {
    ...(path === undefined ? {} : { path }),
    ...(name === undefined ? {} : { name }),
  };
}

export function createCallerStorage(host: HostBridge): CallerStorage {
  return Object.freeze<CallerStorage>({
    get: (id) => callHost(host, "storage.get", { id }),
    byPath: (path) => callHost(host, "storage.byPath", { path }),
    list: ({ prefix } = {}) => callHost(host, "storage.list", prefix === undefined ? {} : { prefix }),
    url: (id) => callHost(host, "storage.url", { id }),
    upload: (field, options = {}) => callHost(host, "storage.upload", { field, ...uploadOptions(options) }),
    uploadFile: (localPath, field, options = {}) =>
      callHost(host, "storage.uploadFile", { localPath, field, ...uploadOptions(options) }),
    async downloadTo(id, localPath) {
      await callHost(host, "storage.downloadTo", { id, localPath });
    },
  });
}
