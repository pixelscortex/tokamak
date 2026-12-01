import { fireEvent, screen } from "@testing-library/dom";
import { render } from "@solidjs/web";
import { expect, test, vi } from "vitest";
import { Toast } from "../src/index.ts";

test("ordinary toasts time out; a sticky toast stays and offers a named action and close button", async () => {
  vi.useFakeTimers();
  const toast = Toast.createToaster();
  const action = vi.fn();
  const root = document.body.appendChild(document.createElement("div"));
  const dispose = render(() => <Toast.Region toaster={toast} />, root);
  try {
    toast("Chat was updated");
    toast("Notes can’t run on this machine", {
      duration: Infinity,
      description: "Update Tokamaq to use it.",
      action: { label: "Open Plugins", onAction: action },
    });
    await vi.advanceTimersByTimeAsync(0);
    expect(screen.getByText("Chat was updated")).toBeTruthy();
    expect(screen.getByRole("region", { name: "Notifications" }).getAttribute("aria-live")).toBeNull();
    await vi.advanceTimersByTimeAsync(6_100);
    expect(screen.queryByText("Chat was updated")).toBeNull();
    expect(screen.getByText("Notes can’t run on this machine")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Dismiss notification" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Open Plugins" }));
    expect(action).toHaveBeenCalledOnce();
    await vi.advanceTimersByTimeAsync(100);
    expect(screen.queryByText("Notes can’t run on this machine")).toBeNull();
  } finally {
    dispose();
    vi.useRealTimers();
  }
});
