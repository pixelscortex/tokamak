import { defineSchema, defineTable, v } from "@tokamaq/sdk";
export default defineSchema({ records: defineTable({ title: v.string(), done: v.boolean() }) });
