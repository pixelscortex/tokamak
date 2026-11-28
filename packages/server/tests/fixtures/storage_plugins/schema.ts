import { defineSchema, defineTable, v } from "@tokamak/sdk";

export default defineSchema({
  attachments: defineTable({
    file: v.file({ accept: ["image/*"], maxSize: 32 }),
    other: v.optional(v.file()),
    name: v.optional(v.string()),
  }),
});
