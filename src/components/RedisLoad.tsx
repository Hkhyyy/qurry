import { useEffect, useState } from "react";
import { Button, IconButton, InfoTip, Text } from "../ui";
import { IcStop } from "../ui/icons";
import { keyTitle } from "../lib/shortcuts";
import type { RedisLoad } from "../features/redis/useRedisLoad";
import { elapsedText } from "./RunningBar";
import { ErrorText } from "./ErrorText";

/** Past this the time shows beside Loading… (a quick load never flickers a number) */
const SHOW_TIME_MS = 1000;

export const fmtBytes = (n: number | null) => (n == null ? "" : n < 1024 ? `${n} B` : n < 1048576 ? `${(n / 1024).toFixed(1)} KB` : `${(n / 1048576).toFixed(1)} MB`);

/** ■ in the toolbar's ⟳ spot while a load runs (as the grid's one button) */
export const StopButton = ({ onClick }: { onClick: () => void }) => (
  <IconButton tone="danger" title={keyTitle("Cancel", "editor.cancel")} onClick={onClick}>
    <IcStop />
  </IconButton>
);

/** Loading… (or `label`…), and past a second how long, with ■ (`onCancel`) */
function Loading({ since, label = "Loading", onCancel }: { since: number; label?: string; onCancel?: () => void }) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const h = setInterval(() => setNow(Date.now()), 100);
    return () => clearInterval(h);
  }, []);
  const ms = Math.max(0, now - since);
  return (
    <div className="rd-load" role="status">
      <Text tone="muted">
        {label}…{ms > SHOW_TIME_MS && <b className="running-time"> {elapsedText(ms)}</b>}
      </Text>
      {onCancel && <StopButton onClick={onCancel} />}
    </div>
  );
}

/** The Terminal's line on its way (a reconnect it waits on has Cancel in the toast) */
export const Running = ({ since }: { since: number }) => <Loading since={since} label="Running" />;

/** A failed load: its reason in one line (the rest in Details) and Retry */
export const LoadFailed = ({ error, onRetry }: { error: string; onRetry: () => void }) => (
  <ErrorText
    error={error}
    look="bar"
    className="rd-load-error"
    actions={
      <Button size="sm" onClick={onRetry}>
        Retry
      </Button>
    }
  />
);

/** Where a Redis browser load's result goes, while it isn't there: Loading… with ■, or the failure with Retry; nothing when idle */
export function RedisLoadState({ load, onCancel, onRetry }: { load: RedisLoad; onCancel?: () => void; onRetry: () => void }) {
  if (load.phase === "loading") return <Loading since={load.since} onCancel={onCancel} />;
  if (load.phase === "failed") return <LoadFailed error={load.error} onRetry={onRetry} />;
  return null;
}

/** A long string shown as its beginning (#269): its full size, why it can't be edited yet (ⓘ) and Load whole value */
export const ValuePreview = ({ size, onLoad }: { size: number; onLoad: () => void }) => (
  <div className="rd-preview" role="status">
    <Text tone="muted">Preview of {fmtBytes(size)}</Text>
    <InfoTip
      about="Preview"
      info={[
        "Only the beginning of a long value is read: Redis serves one command at a time, and sending all of it holds every other client up.",
        "Read-only until the whole value is loaded: saving a preview would replace the value with its beginning.",
      ]}
    />
    <Button size="sm" onClick={onLoad}>
      Load whole value
    </Button>
  </div>
);
