import { hook, internalMutation } from "@tokamaq/sdk";
import { turn } from "plugin:fixture-runner-routing/server";
import { internal } from "./_generated/internal";

export const identity = internalMutation({ handler: (ctx) => ctx.auth });

export const launchTurn = hook(turn.points.launch, {
  async before(ctx, launch) {
    try {
      const auth = await ctx.runMutation(internal.launch.identity, {});
      return { ...launch, launch: auth ? `${auth.user.id}/${auth.device.id}` : "no identity" };
    } catch (error) {
      if (
        typeof error === "object" &&
        error &&
        "kind" in error &&
        error.kind === "runnerCapabilityUnavailable"
      )
        return { ...launch, launch: "Connect a machine to use this profile." };
      throw error;
    }
  },
});
