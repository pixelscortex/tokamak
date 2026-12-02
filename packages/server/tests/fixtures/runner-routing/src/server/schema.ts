import { defineSchema, defineTable, v } from "@tokamaq/sdk";

export default defineSchema({ lines: defineTable({ text: v.string() }) });
