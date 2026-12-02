import type { ReactNode } from "react";
import { ErrorLine } from "../ui";
import { errorView } from "../lib/errorText";
import { useSharedReady } from "../lib/shared";

/**
 * An error where it happened (#240): its one line, Details… and the actions beside it (ui/ErrorLine), read by the shared rule.
 * `error` as the core or the app gave it; `statement`: what ran, when this place knows it
 */
export function ErrorText({ error, statement, actions, look, className }: { error: unknown; statement?: string; actions?: ReactNode; look?: "bar" | "line" | "block"; className?: string }) {
  // Read again once the WebAssembly module has loaded (until then: the first line)
  useSharedReady();
  return <ErrorLine view={errorView(error, statement)} actions={actions} look={look} className={className} />;
}
