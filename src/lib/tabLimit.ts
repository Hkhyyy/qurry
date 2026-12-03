// Tab limit (Settings › Appearance › Editor tabs): off by default, or how many tabs a pane keeps; past it the least recently used
// unpinned tab closes (features/tabs/ops.ts overLimit). GUI only (the TUI has no tab limit), so it is kept in browser storage like the fonts
import { useSyncExternalStore } from "react";

const KEY = "dbtool.tabLimit";
/** What the field offers when the limit is turned on (DataGrip's default) */
export const DEFAULT_TAB_LIMIT = 10;

const load = (): number | null => {
  try {
    const n = Number(localStorage.getItem(KEY));
    return Number.isInteger(n) && n >= 1 ? n : null;
  } catch {
    return null;
  }
};

let current = load();
const subs = new Set<() => void>();

/** The limit, or null when off */
export const tabLimit = () => current;

/** Set (null: off) and save; still applied for this run if saving fails */
export function setTabLimit(n: number | null) {
  current = n;
  try {
    if (n === null) localStorage.removeItem(KEY);
    else localStorage.setItem(KEY, String(n));
  } catch {
    /* applied for this run */
  }
  subs.forEach((f) => f());
}

/** The limit (re-renders on change) */
export function useTabLimit(): number | null {
  return useSyncExternalStore(
    (f) => (subs.add(f), () => void subs.delete(f)),
    () => current,
  );
}
