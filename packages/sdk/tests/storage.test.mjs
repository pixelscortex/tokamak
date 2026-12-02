import { expect, test } from "bun:test";
import { createFunctions, defineSchema, defineTable, v } from "../src/index.ts";

test("v.file describes immutable upload rules and validates a string id", async () => {
  const accept = ["image/*"];
  const file = v.file({ accept, maxSize: 20_000_000 });
  accept.push("text/plain");
  expect(file.description).toEqual({ kind: "file", accept: ["image/*"], maxSize: 20_000_000 });
  expect(v.file().description).toEqual({ kind: "file", accept: [], maxSize: 100_000_000 });
  const { query } = createFunctions(defineSchema({ attachments: defineTable({ file }) }));
  const fn = query({ args: { id: file }, handler: (_ctx, { id }) => id });
  const host = { op: () => null };
  expect(await fn.invoke({ id: "file-id" }, host)).toBe("file-id");
  await expect(fn.invoke({ id: 42 }, host)).rejects.toThrow("file id");
});
