import { query } from "@tokamaq/sdk";

export const read = query({ handler: (ctx) => `Hello, ${ctx.auth.user.name}!` });
