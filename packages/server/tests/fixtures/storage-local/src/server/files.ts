import { action, mutation, query, v } from "@tokamak/sdk";

export const upload = action({
  on: "caller",
  args: { localPath: v.string(), field: v.string(), path: v.optional(v.string()) },
  handler: (ctx, { localPath, field, path }) =>
    ctx.storage.uploadFile(localPath, field, path === undefined ? {} : { path }),
});

export const download = action({
  on: "caller",
  args: { id: v.string(), localPath: v.string() },
  async handler(ctx, { id, localPath }) {
    await ctx.storage.downloadTo(id, localPath);
    return null;
  },
});

export const metadata = action({
  on: "caller",
  args: { id: v.string(), path: v.string() },
  async handler(ctx, { id, path }) {
    return {
      file: await ctx.storage.get(id),
      atPath: await ctx.storage.byPath(path),
      list: await ctx.storage.list({ prefix: "threads/" }),
      url: await ctx.storage.url(id),
    };
  },
});

export const open = action({
  on: "caller",
  handler: (ctx) => ctx.storage.upload("packs.file", { name: "direct.bin" }),
});

type HasLocalTransfer<Context> = Context extends { storage: infer Storage }
  ? Extract<keyof Storage, "uploadFile" | "downloadTo"> extends never
    ? false
    : true
  : false;

export const queryHasTransfer = query({
  handler(ctx) {
    const exposed: HasLocalTransfer<typeof ctx> = false;
    return exposed || "uploadFile" in ctx.storage || "downloadTo" in ctx.storage;
  },
});

export const mutationHasTransfer = mutation({
  handler(ctx) {
    const exposed: HasLocalTransfer<typeof ctx> = false;
    return exposed || "uploadFile" in ctx.storage || "downloadTo" in ctx.storage;
  },
});

export const serverHasTransfer = action({
  on: "server",
  handler(ctx) {
    const exposed: HasLocalTransfer<typeof ctx> = false;
    const storage = "storage" in ctx ? ctx.storage : undefined;
    return (
      exposed ||
      (typeof storage === "object" &&
        storage !== null &&
        ("uploadFile" in storage || "downloadTo" in storage))
    );
  },
});

export const ready = action({ on: "caller", handler: () => true });
