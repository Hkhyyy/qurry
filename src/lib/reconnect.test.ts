import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Reconnecting } from "./api";

const backend = { reconnecting: [] as Reconnecting[], asked: 0, cancelled: [] as string[] };
vi.mock("./api", async (orig) => ({
  ...(await orig<typeof import("./api")>()),
  api: {
    reconnecting: async () => (backend.asked++, backend.reconnecting),
    cancelCall: async (id: string) => void backend.cancelled.push(id),
  },
}));
const { cancelReconnect, cancelWait, ReconnectFailed, RECONNECT_POLL_MS, retryReconnect, useReconnect, waitOn, waitingToast } = await import("./reconnect");

const prod: Reconnecting = { id: "prod", message: "Reconnecting prod through AWS SSM", slow: "Taking longer…", failed: "Couldn't reconnect prod through AWS SSM", cancelled: "Cancelled while reconnecting prod through AWS SSM." };
/** A call that ends when the test says so */
const pending = () => {
  let ok!: (v: string) => void, fail!: (e: unknown) => void;
  const p = new Promise<string>((a, b) => ((ok = a), (fail = b)));
  return { p, ok, fail };
};
const toasts = () => useReconnect.getState().toasts;
const beat = () => vi.advanceTimersByTimeAsync(RECONNECT_POLL_MS);

beforeEach(() => {
  vi.useFakeTimers();
  Object.assign(backend, { reconnecting: [], asked: 0, cancelled: [] });
  useReconnect.setState({ toasts: [] });
});
// The loads have ended: the next beat stops the polling (as it does in the app)
afterEach(async () => {
  await beat();
  vi.useRealTimers();
});

describe("waitOn (#135)", () => {
  it("asks only while a load waits, and nothing shows for a source that doesn't reconnect", async () => {
    await beat();
    expect(backend.asked).toBe(0);
    const c = pending();
    const r = waitOn("dev::shop", () => c.p, () => {});
    backend.reconnecting = [prod];
    await beat();
    expect(backend.asked).toBe(1);
    expect(toasts()).toEqual([]);
    c.ok("done");
    expect(await r).toBe("done");
    await beat();
    expect(backend.asked).toBe(1);
  });

  it("while it waits on a source that reconnects: the toast and the status bar say so; it goes once the load ends", async () => {
    const c = pending();
    const r = waitOn("prod::orders", () => c.p, () => {});
    backend.reconnecting = [prod];
    await beat();
    expect(waitingToast(toasts())).toMatchObject({ phase: "waiting", id: "prod", message: prod.message, slow: prod.slow });
    c.ok("rows");
    await r;
    expect(toasts()).toEqual([]);
  });

  it("a failure keeps the reason and Retry, which runs the load again", async () => {
    const c = pending();
    const retry = vi.fn();
    const r = waitOn("prod", () => c.p, retry);
    backend.reconnecting = [prod];
    await beat();
    backend.reconnecting = [];
    // The core says it couldn't reconnect (its tunnel didn't open)
    c.fail(`${prod.failed}: TargetNotConnected`);
    const e = await r.catch((e) => e);
    expect(e).toBeInstanceOf(ReconnectFailed);
    expect(String(e)).toBe(`${prod.failed}: TargetNotConnected`);
    expect(toasts()).toEqual([{ phase: "failed", id: "prod", title: prod.failed, reason: "TargetNotConnected" }]);
    retryReconnect("prod");
    expect(retry).toHaveBeenCalledOnce();
    expect(toasts()).toEqual([]);
  });

  it("a failure before any poll saw the source reconnect is told by the error: the reason and Retry (#284)", async () => {
    const c = pending();
    const retry = vi.fn();
    const r = waitOn("prod::orders", () => c.p, retry);
    c.fail(`${prod.failed}: Connection refused`);
    const e = await r.catch((e) => e);
    expect(e).toBeInstanceOf(ReconnectFailed);
    expect(backend.asked).toBe(0);
    expect(toasts()).toEqual([{ phase: "failed", id: "prod", title: prod.failed, reason: "Connection refused" }]);
    retryReconnect("prod");
    expect(retry).toHaveBeenCalledOnce();
  });

  it("any other error is the load's own, also when its words come after a colon", async () => {
    const c = pending();
    const r = waitOn("prod", () => c.p, () => {});
    c.fail("permission denied for schema public: Couldn't reconnect prod through SSH");
    expect(await r.catch((e) => e)).toBe("permission denied for schema public: Couldn't reconnect prod through SSH");
    expect(toasts()).toEqual([]);
  });

  it("Cancel stops the source's loads by their call ids and leaves what it cancelled", async () => {
    const [a, b] = [pending(), pending()];
    const ids: string[] = [];
    const ra = waitOn("prod", (id) => (ids.push(id), a.p), () => {});
    const rb = waitOn("prod::other", (id) => (ids.push(id), b.p), () => {});
    backend.reconnecting = [prod];
    await beat();
    cancelReconnect("prod");
    expect(backend.cancelled).toEqual(ids);
    a.fail("Cancelled");
    b.fail("Cancelled");
    const errors = await Promise.all([ra, rb].map((r) => r.catch((e) => String(e))));
    expect(errors).toEqual([prod.cancelled, prod.cancelled]);
    expect(toasts()).toEqual([{ phase: "cancelled", id: "prod", text: prod.cancelled }]);
  });

  it("a load's own Cancel: that load alone while nothing shows, the source's reconnect once the toast says it reconnects", async () => {
    const [a, b] = [pending(), pending()];
    const ids: string[] = [];
    const ra = waitOn("prod", (id) => (ids.push(id), a.p), () => {});
    const rb = waitOn("prod::other", (id) => (ids.push(id), b.p), () => {});
    // Unique across webview reloads (the backend keeps a late cancel for a while), not a counter that starts again
    expect(ids[0]).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-/);
    expect(ids[0]).not.toBe(ids[1]);
    cancelWait(ids[0]);
    expect(backend.cancelled).toEqual([ids[0]]);
    a.fail("Cancelled");
    expect(String(await ra.catch((e) => e))).toBe("Cancelled");
    expect(toasts()).toEqual([]);
    backend.reconnecting = [prod];
    await beat();
    const c = pending();
    const rc = waitOn("prod", (id) => (ids.push(id), c.p), () => {});
    cancelWait(ids[2]);
    expect(backend.cancelled).toEqual([ids[0], ids[1], ids[2]]);
    expect(toasts()).toEqual([{ phase: "cancelled", id: "prod", text: prod.cancelled }]);
    b.fail("Cancelled");
    c.fail("Cancelled");
    expect(await Promise.all([rb, rc].map((r) => r.catch((e) => String(e))))).toEqual([prod.cancelled, prod.cancelled]);
  });

  it("a load cancelled as it answered drops the answer", async () => {
    const c = pending();
    let id = "";
    const r = waitOn("dev", (i) => ((id = i), c.p), () => {});
    cancelWait(id);
    c.ok("rows");
    const e = await r.catch((e) => e);
    expect(e).toBeInstanceOf(ReconnectFailed);
    expect(String(e)).toBe("Cancelled");
  });

  it("an error while nothing reconnects is the load's own", async () => {
    const c = pending();
    const r = waitOn("dev", () => c.p, () => {});
    c.fail("permission denied for table users");
    expect(await r.catch((e) => e)).toBe("permission denied for table users");
    expect(toasts()).toEqual([]);
  });

  it("an error of its own once the source reconnected is the load's, not a failed reconnect", async () => {
    const c = pending();
    const retry = vi.fn();
    const r = waitOn("prod", () => c.p, retry);
    backend.reconnecting = [prod];
    await beat();
    backend.reconnecting = [];
    c.fail("permission denied for schema x");
    expect(await r.catch((e) => e)).toBe("permission denied for schema x");
    expect(toasts()).toEqual([]);
    retryReconnect("prod");
    expect(retry).not.toHaveBeenCalled();
  });

  it("the waiting toast goes once the backend no longer lists the source (after a beat's grace), and comes back if it does again", async () => {
    const c = pending();
    const r = waitOn("prod", () => c.p, () => {});
    backend.reconnecting = [prod];
    await beat();
    expect(waitingToast(toasts())).toBeDefined();
    backend.reconnecting = [];
    await beat();
    expect(waitingToast(toasts()), "a beat's grace: the load may fail as the listing ends").toBeDefined();
    await beat();
    expect(toasts()).toEqual([]);
    backend.reconnecting = [prod];
    await beat();
    expect(waitingToast(toasts())).toBeDefined();
    // It still knows the source's texts: a failure then is a failed reconnect
    backend.reconnecting = [];
    await beat();
    await beat();
    c.fail(`${prod.failed}: TargetNotConnected`);
    expect(await r.catch((e) => e)).toBeInstanceOf(ReconnectFailed);
    expect(toasts()).toEqual([{ phase: "failed", id: "prod", title: prod.failed, reason: "TargetNotConnected" }]);
  });
});
