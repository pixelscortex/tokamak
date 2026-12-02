import { isTauri } from "@tauri-apps/api/core";
import { LocalFunctions } from "../../../packages/runtime/js/local";
import { launchLocalWorker } from "../host/local";
import { createEffect, createSignal, onCleanup, type Accessor } from "solid-js";
import { TokamaqClient, WebSocketTransport } from "@tokamaq/sdk";
import { socketProtocols } from "../host/auth";
import { endpoint, setRemoteRunner, waitRemoteRunner } from "../host/endpoint";
import { syncDisplayName } from "../host/identity";
import type { ServerEndpoint } from "../plugins/adapter";
import { createPluginShell, type PluginRouting, type PluginShell } from "../plugins/views";

// Matches DEVICE_SIGNED_OUT in packages/server/src/websocket.rs.
const DEVICE_SIGNED_OUT = 4001;

export type Connection =
  | { state: "connecting" }
  | { state: "connected"; client: TokamaqClient; plugins: PluginShell; endpoint: ServerEndpoint }
  /** `token`: the server wants a (new) access token before it lets this window in. */
  | { state: "failed"; reason: string; needs?: "token" };

export interface Session {
  connection: Accessor<Connection>;
  retry(): void;
}

export interface SessionOptions {
  routing: PluginRouting;
  getEndpoint?: () => ServerEndpoint | Promise<ServerEndpoint>;
  /**
   * Which server the endpoint belongs to. When it changes, the session drops the old
   * connection (its socket and plugin UI) and connects to the new one.
   */
  server?: Accessor<string>;
  /** The selected server was joined from this desktop. */
  remote?: () => boolean;
  displayName?: () => string | undefined;
  /** Says why a connection failed when the server can tell more than the socket can. */
  explain?: (endpoint: ServerEndpoint) => Promise<{ reason: string; needs?: "token" } | undefined>;
}

export function createSession(options: SessionOptions): Session {
  const [connection, setConnection] = createSignal<Connection>({ state: "connecting" }, { ownedWrite: true });
  let attempt = 0;
  let close = () => {};

  const disconnect = () => {
    attempt++;
    close();
    close = () => {};
  };

  const desktop = isTauri();
  const clearRemote = () => {
    if (desktop) void setRemoteRunner(null).catch(() => {});
  };

  async function connect(current: number) {
    setConnection({ state: "connecting" });
    const workspaceKey = options.server?.();
    const displayName = options.displayName?.();
    const remote = options.remote?.();
    const supplied = await (options.getEndpoint ?? endpoint)();
    if (current !== attempt) return;
    // An empty token is a server that needs one and has none saved; null needs none.
    if (supplied.token === "") {
      clearRemote();
      setConnection({ state: "failed", reason: "This server needs an access token.", needs: "token" });
      return;
    }
    const url = new URL(supplied.ws);
    const socket = new window.WebSocket(url, socketProtocols(supplied.token));
    close = () => socket.close();
    const timeout = setTimeout(() => socket.close(), 10_000);
    let signedOut = false;
    socket.addEventListener("close", (event) => {
      if (current !== attempt || event.code !== DEVICE_SIGNED_OUT) return;
      signedOut = true;
      clearRemote();
      setConnection({ state: "failed", reason: "This device was signed out.", needs: "token" });
    });
    try {
      await new Promise<void>((resolve, reject) => {
        socket.addEventListener(
          "close",
          () => reject(new Error("The connection closed before it was ready.")),
          { once: true },
        );
        socket.addEventListener("open", () => resolve(), { once: true });
        socket.addEventListener("error", () => reject(new Error(`No answer from ${url.host}.`)), {
          once: true,
        });
      });
      if (current !== attempt) return;
      const transport = new WebSocketTransport(socket);
      // Legacy access tokens may open a window without identifying an issued device.
      const key = desktop && remote && /^[a-f0-9]{64}$/i.test(supplied.token ?? "") ? supplied.token : null;
      const local = desktop
        ? new LocalFunctions(
            transport,
            launchLocalWorker,
            url.origin + url.pathname,
            key ? prepareRemoteRunner(supplied.http, key) : undefined,
          )
        : undefined;
      const client = new TokamaqClient(transport, local);
      const plugins = createPluginShell(client, supplied, transport, options.routing, workspaceKey);
      let closed = false;
      const dispose = () => {
        if (closed) return;
        closed = true;
        void local?.close();
        plugins.dispose();
      };
      close = () => {
        dispose();
        transport.close();
      };
      socket.addEventListener("close", () => {
        if (current !== attempt) return;
        dispose();
        if (!signedOut) setConnection({ state: "failed", reason: "The server closed the connection." });
      });
      await syncDisplayName(supplied, displayName);
      if (current !== attempt || closed) return;
      await plugins.connect();
      // A socket that closed while the catalog loaded has already reported its failure.
      if (current === attempt && !closed)
        setConnection({ state: "connected", client, plugins, endpoint: supplied });
    } catch (cause) {
      socket.close();
      if (current !== attempt || signedOut) return;
      const explained = await options.explain?.(supplied).catch(() => undefined);
      if (current !== attempt || signedOut) return;
      if (explained?.needs === "token") clearRemote();
      setConnection({ state: "failed", reason: message(cause), ...explained });
    } finally {
      clearTimeout(timeout);
    }
  }

  const retry = () => {
    disconnect();
    const current = attempt;
    void connect(current).catch((cause) => {
      if (current === attempt) setConnection({ state: "failed", reason: message(cause) });
    });
  };
  const reconcile = () => {
    // Native can outlive the webview. Clear first even if the next socket never opens.
    clearRemote();
    retry();
  };
  if (options.server) createEffect(options.server, reconcile);
  else reconcile();
  onCleanup(disconnect);
  return { connection, retry };
}

function prepareRemoteRunner(origin: string, key: string) {
  const attachment = setRemoteRunner({ origin, key }).catch(() => undefined);
  return async () => {
    const revision = await attachment;
    if (revision === null) return false;
    if (revision !== undefined && (await waitRemoteRunner(revision).catch(() => undefined)) === "registered")
      return true;
    throw new Error("The Runner hasn’t connected to this server yet. Try again in a moment.");
  };
}

function message(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}
