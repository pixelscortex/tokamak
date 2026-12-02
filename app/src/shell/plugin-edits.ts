import type { PluginManifest } from "../../../packages/runtime/js/plugins";
import type { Endpoint } from "../host/endpoint";
import type { BatchOutcome, PluginSource } from "../host/plugin-releases";

type Change = { id: string; next?: PluginManifest };
type Edit = {
  source?: PluginSource;
  ids: readonly string[];
  outcome: Promise<BatchOutcome | undefined>;
  observed: Set<string>;
  expires: number;
};

const byConnection = new WeakMap<Endpoint, Set<Edit>>();

export function ownPluginEdit<T extends BatchOutcome>(
  endpoint: Endpoint,
  request: { source?: PluginSource; ids: readonly string[] },
  run: () => Promise<T>,
): Promise<T> {
  const result = run();
  let edits = byConnection.get(endpoint);
  if (!edits) byConnection.set(endpoint, (edits = new Set()));
  for (const edit of edits) if (edit.expires <= Date.now()) edits.delete(edit);
  const edit: Edit = {
    ...request,
    observed: new Set(),
    expires: Infinity,
    outcome: result.then(
      (outcome) => {
        if (outcome.ok) edit.expires = Date.now() + 30_000;
        else edits.delete(edit);
        return outcome;
      },
      () => {
        edits.delete(edit);
        return undefined;
      },
    ),
  };
  edits.add(edit);
  return result;
}

export async function isOwnPluginChange(endpoint: Endpoint, { id, next }: Change): Promise<boolean> {
  const edits = byConnection.get(endpoint);
  if (!edits) return false;
  for (const edit of edits) {
    if (edit.expires <= Date.now()) {
      edits.delete(edit);
      continue;
    }
    if (edit.observed.has(id)) continue;
    if (!matchesRequest(edit, id, next)) continue;
    // The catalog and the HTTP result travel separately and can arrive in either order.
    const outcome = await edit.outcome;
    if (!outcome?.ok || edit.observed.has(id)) continue;
    if (
      !outcome.results.some(
        (item) =>
          item.id === id &&
          (next
            ? item.status === "installed" && item.version === next.plugin.version
            : item.status === "removed"),
      )
    )
      continue;
    edit.observed.add(id);
    return true;
  }
  return false;
}

function matchesRequest(edit: Edit, id: string, next?: PluginManifest): boolean {
  if (!edit.source) return !next && edit.ids.includes(id);
  // The result also includes dependencies that Settings did not select explicitly.
  const source = next?.source;
  return (
    !!source &&
    source.repo.toLowerCase() === edit.source.repo.toLowerCase() &&
    source.release === edit.source.release
  );
}
