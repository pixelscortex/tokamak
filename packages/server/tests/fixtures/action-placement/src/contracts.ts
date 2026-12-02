import type { Run, TurnResult } from "@tokamaq/sdk/agent-turn";
import { contract, type MachineFailure } from "@tokamaq/sdk";

export const place = contract<{ location(): { depth: number; runner: boolean } | MachineFailure }>("place");

export const localPlace = contract<{ id: string; location(): Promise<number> }>("localPlace", {
  on: "caller",
  dataMethods: true,
});

export const agent = contract<{
  id: string;
  start(run: Run): Promise<TurnResult>;
  wait(input: { signal: AbortSignal }): Promise<void>;
  signalCount(): number;
}>("agent", {
  on: "caller",
});
