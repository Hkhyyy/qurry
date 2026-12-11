// What still runs on the servers when the app quits (#262): the quit question names it, and the app cancels it as it ends
// (AppState::cancel_running). The TUI asks the same in app/pending.rs (running_statements, running_text)
import { counting } from "../grid/rowCount";
import type { Tab } from "../tabs/types";

/** The tabs with a statement on a server (a console's run, a table's load, a load-more, a count), and how many of them are a run
 *  with a statement that changes data */
export function runningStatements(tabs: Tab[]): { n: number; writes: number } {
  const busy = tabs.filter((t) => (t.kind === "console" || t.kind === "table") && (t.running || t.loadingMore || counting(t)));
  return { n: busy.length, writes: busy.filter((t) => t.kind === "console" && t.running && t.runWrites).length };
}

/** The quit question's words about them; "" when nothing runs */
export function runningText({ n, writes }: { n: number; writes: number }): string {
  if (!n) return "";
  const lead = n === 1 ? "1 statement is still running: quitting stops it." : `${n} statements are still running: quitting stops them.`;
  if (!writes) return lead;
  if (n === 1) return `${lead} It may change data: what it has done so far is rolled back.`;
  return `${lead} ${writes} of them may change data: what a stopped one has done so far is rolled back.`;
}
