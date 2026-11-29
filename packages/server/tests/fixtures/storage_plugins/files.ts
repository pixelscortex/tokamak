import { createFunctions, fail, mutation as looseMutation, v, type StorageWriter } from "@tokamaq/sdk";
import { internal } from "./_generated/internal";
import schema from "./schema";

const { query, mutation, internalMutation } = createFunctions(schema);
const id = v.file();

export const open = mutation({
  args: { field: v.string(), path: v.optional(v.string()), name: v.optional(v.string()) },
  handler: (ctx, { field, path, name }) => ctx.storage.upload(field, { path, name }),
});

export const rollbackUpload = mutation({
  handler: async (ctx) => fail("discard", await ctx.storage.upload("attachments.file")),
});

export const queryUpload = query({
  handler: (ctx) => (ctx.storage as StorageWriter).upload("attachments.file"),
});

export const inspect = query({
  args: { id, path: v.string() },
  handler: async (ctx, { id, path }) => ({
    record: await ctx.storage.get(id),
    atPath: await ctx.storage.byPath(path),
    url: await ctx.storage.url(id),
  }),
});

export const get = query({
  args: { id },
  handler: (ctx, { id }) => ctx.storage.get(id),
});

export const list = query({
  args: { prefix: v.optional(v.string()) },
  handler: (ctx, { prefix }) => ctx.storage.list({ prefix }),
});

export const remove = mutation({
  args: { id },
  handler: async (ctx, { id }) => {
    await ctx.storage.delete(id);
    return ctx.storage.get(id);
  },
});

export const throwAfterDelete = mutation({
  args: { id },
  handler: async (ctx, { id }) => {
    await ctx.storage.delete(id);
    throw new Error("discard delete");
  },
});

export const rollbackDelete = internalMutation({
  args: { id },
  handler: async (ctx, { id }) => {
    await ctx.storage.delete(id);
    return fail("discard");
  },
});

export const keepAfterChild = mutation({
  args: { id },
  handler: async (ctx, args) => {
    await ctx.runMutation(internal.files.rollbackDelete, args);
    return ctx.storage.get(args.id);
  },
});

export const insert = mutation({
  args: { file: id },
  handler: (ctx, { file }) => ctx.db.insert("attachments", { file }),
});

export const patch = looseMutation({
  args: { row: v.id("attachments"), file: id },
  handler: (ctx, { row, file }) => ctx.db.patch(row, { other: file }),
});

export const replace = mutation({
  args: { row: v.id("attachments"), file: id },
  handler: (ctx, { row, file }) => ctx.db.replace(row, { file, other: file }),
});
