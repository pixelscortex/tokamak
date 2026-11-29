import { defineSchema, defineTable, v } from "@tokamaq/sdk";

export default defineSchema({ threads: defineTable({ title: v.string() }) });
