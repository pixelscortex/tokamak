import { contract } from "@tokamaq/sdk";

export const directory = contract<{
  list: (args: { text: string }) => Promise<{ name: string; detail: string }[]>;
}>("directory");
