import { fireEvent, screen, waitFor } from "@testing-library/dom";
import { render } from "@solidjs/web";
import { createSignal } from "solid-js";
import { Toast } from "@tokamaq/ui";
import { expect, test, vi } from "vitest";
import type { PluginCatalog, PluginManifest } from "../../packages/runtime/js/plugins";
import type { BatchOutcome } from "../src/host/plugin-releases";
import { ownPluginEdit } from "../src/shell/plugin-edits";
import { observePluginNotices } from "../src/shell/plugin-notices";

const chat = plugin("chat", "Chat");
const notes = plugin("notes", "Notes");
const files = plugin("files", "Files");
function plugin(id: string, name: string): PluginManifest {
  return { plugin: { id, name, version: "1.0.0" }, entries: {}, hashes: { "index.js": "v1" } };
}
const upgraded = (old: PluginManifest) => ({ ...old, hashes: { "index.js": "v2" } });
const catalog = (revision: string, ...plugins: PluginManifest[]): PluginCatalog => ({ revision, plugins });

function mount(initial: PluginCatalog, options?: { local?: PluginCatalog }) {
  const toast = Toast.createToaster();
  const [metadata, setMetadata] = createSignal(initial, { ownedWrite: true });
  const endpoint = { http: "http://localhost", ws: "ws://localhost/ws", token: null };
  const openPlugins = vi.fn();
  const root = document.body.appendChild(document.createElement("div"));
  const dispose = render(() => {
    observePluginNotices({
      catalog: metadata,
      endpoint,
      toast,
      openPlugins,
      remoteRunner: options?.local ? async () => options.local : undefined,
    });
    return <Toast.Region toaster={toast} />;
  }, root);
  return { endpoint, setMetadata, dispose, openPlugins };
}

test("the first catalog is quiet; a batch of same-version rebuilds becomes one notice", async () => {
  const view = mount(catalog(""));
  try {
    view.setMetadata(catalog("first", chat, notes, files));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(screen.queryByRole("region", { name: "Notifications" })).toBeNull();
    view.setMetadata(catalog("next", upgraded(chat), upgraded(notes), upgraded(files)));
    expect(await screen.findByText("3 plugins were updated")).toBeTruthy();
    expect(screen.getAllByText("Chat, Notes, Files").length).toBeGreaterThan(0);
    expect(screen.queryByText("Chat was updated")).toBeNull();
  } finally {
    view.dispose();
  }
});

test.each(["before", "after"])(
  "an own edit reported %s the HTTP result is quiet but unrelated changes still show",
  async (order) => {
    const view = mount(catalog("first", chat, notes));
    try {
      const source = { repo: "example/tools", release: "v2" };
      const installed = { ...upgraded(chat), source };
      let finish!: (result: BatchOutcome) => void;
      const pending = ownPluginEdit(
        view.endpoint,
        { source, ids: ["chat"] },
        () =>
          new Promise<BatchOutcome>((resolve) => {
            finish = resolve;
          }),
      );
      const publish = () => view.setMetadata(catalog("next", installed, upgraded(notes)));
      if (order === "before") publish();
      finish({ ok: true, results: [{ id: "chat", status: "installed", version: "1.0.0" }] });
      await pending;
      if (order === "after") publish();
      expect(await screen.findByText("Notes was updated")).toBeTruthy();
      expect(screen.queryByText("Chat was updated")).toBeNull();
      expect(screen.queryByText("2 plugins were updated")).toBeNull();
    } finally {
      view.dispose();
    }
  },
);

test("a Runner that rejects the new build gets an update notice with a Plugins action", async () => {
  const view = mount(catalog("first", chat), {
    local: { ...catalog("local"), skipped: { chat: "Unsupported plugin artifact version" } },
  });
  try {
    view.setMetadata(
      catalog("next", {
        ...upgraded(chat),
        entries: { local: { entry: "index.js", code: "index.js" } },
      }),
    );
    expect(await screen.findByText("Chat can’t run on this machine")).toBeTruthy();
    expect(screen.getAllByText("Update Tokamaq to use it.").length).toBeGreaterThan(0);
    expect(screen.queryByText("Chat was updated")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Open Plugins" }));
    await waitFor(() => expect(view.openPlugins).toHaveBeenCalledOnce());
  } finally {
    view.dispose();
  }
});

test("a machine without the server's builds is told so on connect", async () => {
  const withLocal = { ...chat, entries: { local: { entry: "index.js", code: "index.js" } } };
  const view = mount(catalog("first", withLocal), { local: catalog("local") });
  try {
    expect(await screen.findByText("Chat can’t run on this machine")).toBeTruthy();
    expect(screen.getAllByText("Install this server’s build in Plugins settings.").length).toBeGreaterThan(0);
    expect(screen.queryByText("Chat was added")).toBeNull();
  } finally {
    view.dispose();
  }
});
