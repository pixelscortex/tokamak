import type {} from "@tokamaq/sdk/web";
import { action, httpAction, mutation, query, v } from "@tokamaq/sdk";

const id = v.file();

export const open = action({
  handler: (ctx) => ctx.storage.upload("attachments.file", { path: "action.png" }),
});

export const records = action({
  args: { id, path: v.string() },
  handler: async (ctx, { id, path }) => ({
    record: await ctx.storage.get(id),
    byPath: await ctx.storage.byPath(path),
    list: await ctx.storage.list(),
    prefix: await ctx.storage.list({ prefix: "action" }),
    url: await ctx.storage.url(id),
  }),
});

export const roundTrip = action({
  args: { length: v.number() },
  handler: async (ctx, { length }) => {
    const data = new Uint8Array(length);
    for (let i = 0; i < data.length; i++) data[i] = (i * 31 + (i >>> 17)) & 255;
    const id = await ctx.storage.store(data, "attachments.other");
    const persisted = await ctx.storage.bytes(id);
    return {
      id,
      equal:
        persisted instanceof Uint8Array &&
        persisted.length === data.length &&
        persisted.every((byte, i) => byte === data[i]),
    };
  },
});

export const storeText = action({
  args: { text: v.string(), path: v.string() },
  handler: async (ctx, { text, path }) => {
    const id = await ctx.storage.store(text, "attachments.other", {
      path,
      name: "report.csv",
      type: "text/csv",
    });
    return { record: await ctx.storage.get(id), text: await ctx.storage.text(id) };
  },
});

export const readBytes = action({
  args: { id },
  handler: async (ctx, { id }) => (await ctx.storage.bytes(id)).byteLength,
});

export const readText = action({
  args: { id },
  handler: (ctx, { id }) => ctx.storage.text(id),
});

export const sniffedType = action({
  handler: (ctx) =>
    ctx.storage.store(Uint8Array.of(137, 80, 78, 71, 13, 10, 26, 10), "attachments.file", {
      type: "text/plain",
    }),
});

export const wrongType = action({
  handler: (ctx) => ctx.storage.store("Not a PNG", "attachments.file", { type: "text/plain" }),
});

export const tooBigForField = action({
  handler: (ctx) => ctx.storage.store(new Uint8Array(33), "attachments.file"),
});

export const deleteInAction = action({
  args: { id },
  // @ts-expect-error delete belongs to mutations
  handler: (ctx, { id }) => ctx.storage.delete(id),
});

export const storeInMutation = mutation({
  // @ts-expect-error store belongs to server actions
  handler: (ctx) => ctx.storage.store("forbidden", "attachments.other"),
});

export const bytesInQuery = query({
  args: { id },
  // @ts-expect-error bytes belongs to server actions
  handler: (ctx, { id }) => ctx.storage.bytes(id),
});

export const callerTyping = action({
  on: "caller",
  // @ts-expect-error Runner actions do not have server action storage
  handler: (ctx) => ctx.storage.store("forbidden", "attachments.other"),
});

export const httpStorage = httpAction({
  path: "/files",
  handler: async (ctx) => {
    const id = await ctx.storage.store("HTTP storage 🥁", "attachments.other", {
      path: "http.txt",
      type: "text/plain",
    });
    return Response.json({ record: await ctx.storage.byPath("http.txt"), text: await ctx.storage.text(id) });
  },
});
