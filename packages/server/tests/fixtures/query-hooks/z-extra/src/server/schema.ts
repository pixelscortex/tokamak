import { defineSchema, defineTable, v } from "@tokamaq/sdk";

export default defineSchema({ events: defineTable({ name: v.string() }) });
