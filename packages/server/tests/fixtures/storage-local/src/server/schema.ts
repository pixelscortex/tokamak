import { defineSchema, defineTable, v } from "@tokamaq/sdk";

export default defineSchema({
  packs: defineTable({
    file: v.file({ maxSize: 64 * 1024 * 1024 }),
    text: v.file({ accept: ["text/plain"], maxSize: 64 }),
  }),
});
