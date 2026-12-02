import { describe, expect, it } from "vitest";
import { errorView, plainError, statusText } from "./errorText";

// The core's text for a PostgreSQL error with its fields (qurry_shared::error_text::with_fields)
const PG =
  "error returned from database: cannot drop table users because other objects depend on it (position 6)\u001e" +
  JSON.stringify({ code: "2BP01", severity: "ERROR", detail: "constraint orders_user_id_fkey on table orders depends on table users", hint: "Use DROP ... CASCADE to drop the dependent objects too." });

describe("errorView", () => {
  it("shows a PostgreSQL error as DataGrip does, DETAIL, HINT and the position in Details", () => {
    const v = errorView(PG, "drop table users");
    expect(v.summary).toBe("[2BP01] ERROR: cannot drop table users because other objects depend on it");
    expect(v.fields).toEqual([
      ["Detail", "constraint orders_user_id_fkey on table orders depends on table users"],
      ["Hint", "Use DROP ... CASCADE to drop the dependent objects too."],
      ["Position", "6"],
    ]);
    expect(v.details).toBe(
      "[2BP01] ERROR: cannot drop table users because other objects depend on it\n  Detail: constraint orders_user_id_fkey on table orders depends on table users\n  Hint: Use DROP ... CASCADE to drop the dependent objects too.\n  Position: 6\n\nStatement:\ndrop table users",
    );
    expect(plainError(PG)).toBe("error returned from database: cannot drop table users because other objects depend on it (position 6)");
  });

  it("puts MySQL's SQLSTATE and error number in brackets", () => {
    expect(errorView("error returned from database: 1146 (42S02): Table 'shop.order_items' doesn't exist").summary).toBe("[42S02][1146] Table 'shop.order_items' doesn't exist");
  });

  it("splits Qurry's message into its first sentence and the explanation", () => {
    const v = errorView("The server didn't set up TLS, so Qurry didn't send the password. If it's an old server and the network is trusted, turn it on.");
    expect(v.summary).toBe("The server didn't set up TLS, so Qurry didn't send the password");
    expect(v.explanation).toBe("If it's an old server and the network is trusted, turn it on.");
    // A long first sentence "Couldn't …: why" keeps its heading
    expect(errorView(`Couldn't load more rows: ${"The data source reconnected since this result was read, ".repeat(2)}so a new connection wouldn't match.`).summary).toBe("Couldn't load more rows");
  });

  it("keeps the short reason in the line and what to do after it (#240 review)", () => {
    const v = errorView(
      "Couldn't load more rows: it was read in a transaction that changed data. Run it again on its own to load more rows. Its cursor ended when the next statement ran (COMMIT). Another connection doesn't see that transaction's changes.",
    );
    expect([v.summary, v.action]).toEqual(["Couldn't load more rows: it was read in a transaction that changed data", "Run it again on its own to load more rows."]);
    expect(v.details).toContain("Another connection doesn't see that transaction's changes.");
    // The status bar: the line, then what to do
    expect(statusText("Couldn't list the databases: permission denied for database \"shop_app\"\nSet a default database you can connect to.")).toBe(
      "Couldn't list the databases: permission denied for database \"shop_app\". Set a default database you can connect to.",
    );
  });

  it("reads a multi-line message: the driver's words in brackets and the statement", () => {
    const v = errorView("The report ran into its time limit. Try again later.\n(error returned from database: canceling statement due to statement timeout)\n→ select * from pg_stat_activity");
    expect([v.summary, v.explanation, v.server, v.statement]).toEqual(["The report ran into its time limit", "Try again later.", "canceling statement due to statement timeout", "select * from pg_stat_activity"]);
  });

  it("status bar: an error's summary, a plain message as it is", () => {
    expect(statusText(PG)).toBe("[2BP01] ERROR: cannot drop table users because other objects depend on it");
    expect(statusText("4 rows retrieved in 12 ms")).toBe("4 rows retrieved in 12 ms");
  });
});
