import { defineSchema, defineTable, v } from "@tokamaq/sdk";

export default defineSchema({ users: defineTable({ name: v.string() }) });
