// How an error is shown (#240): its one line and its Details, read by the shared rule (qurry_shared::error_text, the TUI's too)
import { sharedOr, type ErrorView } from "./shared";

/** The core appends a database error's fields after this character (qurry_shared::error_text::with_fields) */
const MARK = "\u001e";

/** The error's text without the fields the core adds: what to match on */
export const plainError = (text: string) => text.split(MARK)[0];

/** Without the WebAssembly module: the first line, and the whole text as Details */
function fallback(text: string, statement?: string): ErrorView {
  const plain = plainError(text).trim();
  const details = statement ? `${plain}\n\nStatement:\n${statement}` : plain;
  return { summary: plain.split("\n")[0], fields: [], details };
}

/** An error text (from the core, or one the app wrote) as its one line and Details; `statement`: what ran, when the place knows */
export const errorView = (error: unknown, statement?: string): ErrorView => {
  const text = String(error);
  return sharedOr(fallback(text, statement), (s) => s.errorView(text, statement));
};

/** What the status bar shows: an error's summary, other messages as they are */
export const statusText = (text: string): string => sharedOr(plainError(text).split("\n")[0], (s) => s.statusText(text));
