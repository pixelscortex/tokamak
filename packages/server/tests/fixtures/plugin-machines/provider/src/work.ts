import { provide } from "@tokamaq/sdk";
import { probe } from "plugin:machine-outsider/contracts";

export const provider = provide(probe, { read: async () => "provider" });
