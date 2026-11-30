import { createMemo, createSignal, createUniqueId, For, onCleanup, Show } from "solid-js";
import type { JSX } from "@solidjs/web";
import { Button } from "@tokamaq/ui";
import { bearerHeaders } from "../host/auth";
import type { Endpoint } from "../host/endpoint";
import { type BatchOutcome, installPlugins } from "../host/plugin-releases";
import { type InstalledPlugin, type InstalledPlugins, type LoadedPlugin, readInstalled } from "./installed";
import { Outcome } from "./plugin-outcome";

/** How this machine's copy compares with a server plugin's recorded build. */
export function machineState(
  server: LoadedPlugin,
  local: InstalledPlugin | undefined,
): "same" | "missing" | "other" {
  if (!local || local.state !== "loaded") return "missing";
  const want = server.source;
  const have = local.source;
  if (want && have && want.repo.toLowerCase() === have.repo.toLowerCase() && want.release === have.release)
    return "same";
  return "other";
}

const machineLabel = { same: "Same build", missing: "Not installed", other: "Other build" } as const;

/**
 * "On this machine" (desktop app on another server): agents run a plugin's caller
 * actions on this machine's Runner, which never downloads builds itself. For each
 * server plugin with a recorded source, this compares the Runner's copy and installs
 * the missing or different ones from the same repository and release, on request.
 */
export function ThisMachineSection(props: {
  serverPlugins: InstalledPlugin[];
  local: () => Promise<Endpoint>;
}): JSX.Element {
  const label = createUniqueId();
  const [local, setLocal] = createSignal<{ endpoint: Endpoint; installed: InstalledPlugins }>();
  const [problem, setProblem] = createSignal<string>();
  const [busy, setBusy] = createSignal(false);
  const [outcome, setOutcome] = createSignal<BatchOutcome>();
  const closed = new AbortController();
  onCleanup(() => closed.abort());

  async function read() {
    try {
      const endpoint = await props.local();
      const response = await fetch(new URL("/plugins", endpoint.http), {
        headers: bearerHeaders(endpoint.token),
        signal: AbortSignal.any([closed.signal, AbortSignal.timeout(10_000)]),
      });
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      const installed = readInstalled(await response.json());
      if (closed.signal.aborted) return;
      setLocal({ endpoint, installed });
      setProblem(undefined);
    } catch {
      if (!closed.signal.aborted) setProblem("Couldn’t read the plugins on this machine.");
    }
  }
  void read();

  const withSource = createMemo(() =>
    props.serverPlugins.filter(
      (plugin): plugin is LoadedPlugin => plugin.state === "loaded" && !!plugin.source,
    ),
  );
  const byHand = createMemo(
    () => props.serverPlugins.filter((plugin) => plugin.state === "loaded" && !plugin.source).length,
  );
  const rows = createMemo(() => {
    const mine = new Map(local()?.installed.plugins.map((plugin) => [plugin.key, plugin]));
    return withSource().map((plugin) => ({ plugin, state: machineState(plugin, mine.get(plugin.id)) }));
  });
  const wanted = () => rows().filter((row) => row.state !== "same");

  async function install() {
    const target = local();
    if (!target) return;
    // One batch per repository and release, the same builds the server installed.
    const groups = new Map<string, { repo: string; tag: string; ids: string[] }>();
    for (const { plugin } of wanted()) {
      const source = plugin.source!;
      const key = `${source.repo.toLowerCase()}@${source.release}`;
      const group = groups.get(key) ?? { repo: source.repo, tag: source.release, ids: [] };
      group.ids.push(plugin.id);
      groups.set(key, group);
    }
    setBusy(true);
    setOutcome(undefined);
    setProblem(undefined);
    const combined: BatchOutcome = { ok: true, results: [] };
    try {
      for (const group of groups.values()) {
        const result = await installPlugins(
          target.endpoint,
          { repo: group.repo, tag: group.tag, plugins: group.ids },
          closed.signal,
        );
        if (closed.signal.aborted) return;
        combined.ok &&= result.ok;
        combined.results.push(...result.results);
        if (result.error)
          combined.error = [combined.error, `${group.repo}: ${result.error}`].filter(Boolean).join(" ");
      }
      setOutcome(combined);
      await read();
    } catch {
      if (!closed.signal.aborted) setProblem("Couldn’t confirm the install on this machine.");
    } finally {
      if (!closed.signal.aborted) setBusy(false);
    }
  }

  const names = createMemo(() => new Map(withSource().map((plugin) => [plugin.id, plugin.name])));
  return (
    <section aria-labelledby={label} class="mt-6">
      <h3 id={label} class="flex h-6 items-center text-label text-ink-3">
        On this machine
      </h3>
      <p class="py-1 text-row text-ink-2">
        Agents on this machine run plugin actions with this machine’s builds. Install the same builds the
        server has.
      </p>
      <Show when={problem()}>
        {(message) => (
          <p role="alert" class="mt-2 text-row text-removed">
            {message()}
          </p>
        )}
      </Show>
      <Show
        when={local()}
        fallback={
          <Show when={!problem()}>
            <p class="mt-2 text-row text-ink-3">Reading this machine…</p>
          </Show>
        }
      >
        <Show
          when={withSource().length > 0}
          fallback={<p class="py-3 text-row text-ink-2">No server plugin has a recorded source to copy.</p>}
        >
          <ul class="mt-1" aria-label="Plugins on this machine">
            <For each={rows()}>
              {(row) => (
                <li class="flex items-start gap-3 py-2">
                  <div class="min-w-0 flex-1">
                    <p class="text-row font-medium text-ink">{row.plugin.name}</p>
                    <p class="text-data wrap-anywhere text-ink-3">
                      {row.plugin.source!.repo} {row.plugin.source!.release}
                    </p>
                  </div>
                  <span
                    class={
                      row.state === "same"
                        ? "shrink-0 text-label text-ink-3"
                        : "shrink-0 text-label text-ink-2"
                    }
                  >
                    {machineLabel[row.state]}
                  </span>
                </li>
              )}
            </For>
          </ul>
          <div class="mt-2 flex justify-end">
            <Button disabled={busy() || wanted().length === 0} onClick={() => void install()}>
              {busy() ? "Installing…" : "Install on this machine"}
            </Button>
          </div>
        </Show>
        <Show when={byHand() > 0}>
          <p class="mt-2 text-row text-ink-3">
            {byHand()} {byHand() === 1 ? "plugin was" : "plugins were"} placed on the server by hand; copy{" "}
            {byHand() === 1 ? "its build" : "their builds"} to this machine yourself.
          </p>
        </Show>
      </Show>
      <Show when={outcome()}>
        {(result) => <Outcome outcome={result()} names={names()} label="Results on this machine" />}
      </Show>
    </section>
  );
}
