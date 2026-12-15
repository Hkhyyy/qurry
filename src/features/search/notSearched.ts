// Full-text Search's tables that weren't searched to their end (#272): the Find panel names them, so they never read as "no match"

const tables = (n: number) => `${n} ${n === 1 ? "table" : "tables"}`;

/** "2 tables not searched: 1 timed out, 1 failed"; null when every table was searched */
export function notSearchedLine(timedOut: number, failed: number): string | null {
  if (!timedOut && !failed) return null;
  const why = [timedOut && `${timedOut} timed out`, failed && `${failed} failed`].filter(Boolean).join(", ");
  return `${tables(timedOut + failed)} not searched: ${why}`;
}
