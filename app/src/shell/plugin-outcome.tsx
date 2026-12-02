import { createSignal, For, onCleanup, Show } from "solid-js";
import type { JSX } from "@solidjs/web";
import { Button, Dialog } from "@tokamaq/ui";
import type { Endpoint } from "../host/endpoint";
import { type BatchOutcome, type InstallResult, removePlugins } from "../host/plugin-releases";
import type { LoadedPlugin } from "./installed";
import { ownPluginEdit } from "./plugin-edits";

const resultLabel: Record<InstallResult["status"], string> = {
  installed: "Installed",
  unchanged: "Unchanged",
  removed: "Removed",
  failed: "Failed",
};

/** Per-plugin results of an install or remove, with the server's reason on each failure. */
export function Outcome(props: {
  outcome: BatchOutcome;
  names: Map<string, string>;
  label: string;
}): JSX.Element {
  return (
    <div class="mt-3">
      <Show when={props.outcome.error}>
        {(error) => (
          <p role="alert" class="text-row wrap-break-word text-removed">
            {error()}
          </p>
        )}
      </Show>
      <Show when={props.outcome.results.length > 0}>
        <div role={props.outcome.ok ? "status" : "alert"}>
          <ul aria-label={props.label}>
            <For each={props.outcome.results}>
              {(result) => (
                <li class="flex items-start gap-3 py-1">
                  <div class="min-w-0 flex-1">
                    <p class="text-row text-ink">
                      {props.names.get(result.id) ?? result.id}{" "}
                      <span class="text-data text-ink-3">{result.version}</span>
                    </p>
                    <Show when={result.reason}>
                      {(reason) => <p class="text-row wrap-break-word text-ink-2">{reason()}</p>}
                    </Show>
                  </div>
                  <span
                    class={
                      result.status === "failed"
                        ? "shrink-0 text-label text-removed"
                        : "shrink-0 text-label text-ink-3"
                    }
                  >
                    {resultLabel[result.status]}
                  </span>
                </li>
              )}
            </For>
          </ul>
        </div>
      </Show>
    </div>
  );
}

/** The confirm step before `POST /plugins/remove`; the server's refusal shows in the dialog. */
export function RemoveDialog(props: {
  endpoint: Endpoint;
  plugin: LoadedPlugin;
  close(): void;
  removed(): void;
}): JSX.Element {
  const [busy, setBusy] = createSignal(false);
  const [outcome, setOutcome] = createSignal<BatchOutcome>();
  const [problem, setProblem] = createSignal<string>();
  const controller = new AbortController();
  onCleanup(() => controller.abort());
  const description = `${props.plugin.name} stops loading and its build leaves the plugins folder. Its table data stays on this server; its window state, stored files and plugin machines are cleared.`;
  async function remove() {
    setBusy(true);
    setProblem(undefined);
    setOutcome(undefined);
    try {
      const ids = [props.plugin.id];
      const result = await ownPluginEdit(props.endpoint, { ids }, () =>
        removePlugins(props.endpoint, ids, controller.signal),
      );
      if (controller.signal.aborted) return;
      if (result.ok) {
        props.removed();
        props.close();
        return;
      }
      setOutcome(result);
    } catch {
      if (!controller.signal.aborted)
        setProblem("Couldn’t confirm the removal. Check the installed list before trying again.");
    } finally {
      if (!controller.signal.aborted) setBusy(false);
    }
  }
  const reasons = () => {
    const result = outcome();
    return result?.error ?? result?.results.find((entry) => entry.reason)?.reason;
  };
  return (
    <Dialog.Root open onOpenChange={(open) => !open && !busy() && props.close()}>
      <Dialog.Content>
        <Dialog.Title>Remove {props.plugin.name}</Dialog.Title>
        <Dialog.Description>{description}</Dialog.Description>
        <div class="flex flex-col gap-4">
          <Show when={reasons() ?? problem()}>
            {(reason) => (
              <p role="alert" class="text-row wrap-break-word text-removed">
                {reason()}
              </p>
            )}
          </Show>
          <div class="flex flex-wrap items-center justify-end gap-2">
            <Dialog.Close variant="ghost" disabled={busy()}>
              Cancel
            </Dialog.Close>
            <Button
              variant="destructive"
              disabled={busy()}
              data-agent-confirm={description}
              onClick={() => void remove()}
            >
              {busy() ? "Removing…" : "Remove"}
            </Button>
          </div>
        </div>
      </Dialog.Content>
    </Dialog.Root>
  );
}
