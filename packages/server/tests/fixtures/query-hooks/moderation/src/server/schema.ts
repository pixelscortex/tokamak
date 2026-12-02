import { defineSchema, defineTable, v } from "@tokamaq/sdk";

export default defineSchema({
  bans: defineTable({ name: v.string() }),
  benchWrites: defineTable({ name: v.string() }),
});
