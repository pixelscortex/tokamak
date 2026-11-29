import { action } from "@tokamaq/sdk";

export const ready = action({ handler: () => "workspace ready" });
