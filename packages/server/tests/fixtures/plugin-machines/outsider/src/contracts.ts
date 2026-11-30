import { contract } from "@tokamaq/sdk";

export const probe = contract<{ read(input: {}): Promise<string> }>("probe", { on: "caller" });
