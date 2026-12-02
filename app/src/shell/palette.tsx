import { For, onCleanup } from "solid-js";
import type { JSX } from "@solidjs/web";
import { Command, Dialog, Icon, Kbd } from "@tokamaq/ui";
import { keys, useShell } from "./context";
import type { ThemeChoice } from "./theme";

const themes: { value: ThemeChoice; label: string }[] = [
  { value: "system", label: "Use the system theme" },
  { value: "dark", label: "Use the dark theme" },
  { value: "light", label: "Use the light theme" },
];

/** Search over what the shell knows today: the installed views and its own commands. */
export function Palette(): JSX.Element {
  const shell = useShell();
  const views = () => {
    const connection = shell.session.connection();
    return connection.state === "connected" ? connection.plugins.views() : [];
  };
  // A modal dialog keeps the page inert until its fade-out ends, which swallowed a click on
  // Settings right after choosing a result. trap-focus keeps Tab inside without that, the
  // fading layers let presses through, and focus goes back only if nothing else took it.
  let content: HTMLElement | undefined;
  let before: HTMLElement | null = null;
  const remember = (event: FocusEvent) => {
    if (!content?.contains(event.target as Node)) before = event.target as HTMLElement;
  };
  document.addEventListener("focusin", remember);
  onCleanup(() => document.removeEventListener("focusin", remember));
  const finalFocus = () => {
    const active = document.activeElement as HTMLElement | null;
    return active && active !== document.body && !content?.contains(active) ? active : before;
  };
  const run = (value: string) => {
    shell.setPaletteOpen(false);
    const [kind, ...rest] = value.split(":");
    const target = rest.join(":");
    if (kind === "view") {
      const view = views().find((candidate) => `${candidate.plugin}/${candidate.id}` === target);
      if (view) shell.navigation.openView(view);
    } else if (kind === "theme") shell.theme.choose(target as ThemeChoice);
    else if (value === "sidebar") shell.sidebar.toggle();
    else if (value === "kit") shell.navigation.go("/kit");
  };
  return (
    <Dialog.Root
      modal="trap-focus"
      open={shell.paletteOpen()}
      onOpenChange={(open: boolean) => shell.setPaletteOpen(open)}
    >
      <Dialog.Backdrop class="data-ending-style:pointer-events-none" />
      <Dialog.Content
        ref={(element: HTMLElement) => (content = element)}
        finalFocus={finalFocus}
        variant="palette"
      >
        <Dialog.Title class="sr-only">Search</Dialog.Title>
        <Command.Root onAction={run}>
          <Command.Search label="Search views and commands" placeholder="Search views and commands" />
          <Command.Empty>Nothing matches.</Command.Empty>
          <Command.List>
            <Command.Group>
              <Command.GroupLabel>Views</Command.GroupLabel>
              <For each={views()}>
                {(view) => (
                  <Command.Item value={`view:${view.plugin}/${view.id}`}>
                    {view.icon && <Icon path={view.icon} class="text-ink-3" />}
                    {view.title}
                  </Command.Item>
                )}
              </For>
            </Command.Group>
            <Command.Separator />
            <Command.Group>
              <Command.GroupLabel>Window</Command.GroupLabel>
              <Command.Item value="sidebar">
                {shell.sidebar.shown() ? "Hide sidebar" : "Show sidebar"}
                <Kbd keys={keys.sidebar} />
              </Command.Item>
              <For each={themes}>
                {(theme) => <Command.Item value={`theme:${theme.value}`}>{theme.label}</Command.Item>}
              </For>
              <Command.Item value="kit">Open the UI kit</Command.Item>
            </Command.Group>
          </Command.List>
        </Command.Root>
      </Dialog.Content>
    </Dialog.Root>
  );
}
