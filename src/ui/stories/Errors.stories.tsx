import type { Meta, StoryObj } from "@storybook/react-vite";
import { expect, userEvent, waitFor, within } from "storybook/test";
// Fake backend (same as the app's ?mock): Test Connection to 10.0.0.12 and the LAN dev source fail for want of TLS
import "../../lib/mock";
import App from "../../App";
import { dialectOf, type ConnectionView, type QueryResult } from "../../lib/api";
import { ConnectionDialog } from "../../components/ConnectionDialog";
import { ConsolePane } from "../../components/ConsolePane";
import { ErrorText } from "../../components/ErrorText";
import { ResultGrid } from "../../components/ResultGrid";
import { StatusBar } from "../../features/settings/StatusBar";
import { Button, Text } from "..";

/**
 * Errors (#240): one line where it happened — the server's message with its SQLSTATE in brackets as DataGrip writes it, or Qurry's
 * first sentence — then Details… (a popover with the whole text and Copy) and the actions that go on. The status bar says the line only
 */
const meta: Meta = { title: "GUI/6 Errors", parameters: { layout: "fullscreen" } };
export default meta;
type S = StoryObj;
const noop = () => {};
const themed = (theme: "dark" | "light") => ({ globals: { theme } });

/** The core's text for a server error with its fields (qurry_shared::error_text::with_fields) */
const withFields = (text: string, fields: Record<string, string>) => `${text}\u001e${JSON.stringify(fields)}`;
const DROP = withFields("error returned from database: cannot drop table users because other objects depend on it", {
  code: "2BP01",
  severity: "ERROR",
  detail: "constraint orders_user_id_fkey on table orders depends on table users",
  hint: "Use DROP ... CASCADE to drop the dependent objects too.",
});
const NO_FUNCTION = withFields("error returned from database: function lower(integer) does not exist (position 8)", {
  code: "42883",
  severity: "ERROR",
  hint: "No function matches the given name and argument types. You might need to add explicit type casts.",
});
const MYSQL = withFields("error returned from database: 1146 (42S02): Table 'shop.order_items' doesn't exist", { code: "42S02", number: "1146" });
const LOAD_MORE =
  "Couldn't load more rows: the data source reconnected and the old session had a setting (it ran SET). Run the query again to load more rows. A new connection doesn't have it. A data source reconnects when its settings are saved, it is disconnected or dropped for being idle, or its connection is lost; the result's session ended with the old connection.";
const REPORT =
  "The report ran into its time limit (30 s, or a stricter one set on the server). The server may be busy or the statistics very large: try again later.\n(error returned from database: canceling statement due to statement timeout)";

/** The piece in each place it sits: under a grid (bar), in a log or tree (line), in a dialog or toast (block), with and without actions */
function Looks() {
  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 10, padding: 16, maxWidth: 720, minHeight: "100vh", boxSizing: "border-box", background: "var(--ui-bg)" }}>
      <Text size="sm" tone="muted">PostgreSQL, DETAIL and HINT (bar, with an action)</Text>
      <ErrorText error={DROP} statement="drop table users" look="bar" actions={<Button size="sm">Run again</Button>} />
      <Text size="sm" tone="muted">PostgreSQL, HINT and the position (line)</Text>
      <ErrorText error={NO_FUNCTION} statement="select lower(42)" look="line" />
      <Text size="sm" tone="muted">MySQL: SQLSTATE and the error number (nothing more, so no Details)</Text>
      <ErrorText error={MYSQL} look="bar" />
      <Text size="sm" tone="muted">Qurry's message: its first sentence, the rest in Details (block)</Text>
      <ErrorText error={LOAD_MORE} look="block" actions={<Button size="sm">Run again</Button>} />
      <Text size="sm" tone="muted">Several lines: Qurry's words and the driver's in brackets</Text>
      <ErrorText error={REPORT} look="block" actions={<Button size="sm">Retry</Button>} />
      <Text size="sm" tone="muted">Narrow (a tree): the actions go under the line, which ends in …</Text>
      <div style={{ width: 240, background: "var(--ui-surface)", padding: "4px 8px" }}>
        <ErrorText error={LOAD_MORE} look="line" actions={<Button size="sm">Allow unencrypted</Button>} />
      </div>
    </div>
  );
}
const openDetails = async ({ canvasElement }: { canvasElement: HTMLElement }) => {
  const c = within(canvasElement);
  await userEvent.click((await c.findAllByRole("button", { name: "Details…" }))[0]);
  await waitFor(() => expect(within(canvasElement.ownerDocument.body).getByRole("region", { name: "Error Details" })).toBeTruthy());
};
export const ErrorLooks: S = { name: "Error line — every look (dark)", ...themed("dark"), render: () => <Looks /> };
export const ErrorLooksLight: S = { name: "Error line — every look (light)", ...themed("light"), render: () => <Looks /> };
export const ErrorDetails: S = { name: "Error line — Details open (dark)", ...themed("dark"), render: () => <Looks />, play: openDetails };
export const ErrorDetailsLight: S = { name: "Error line — Details open (light)", ...themed("light"), render: () => <Looks />, play: openDetails };

/** The console: the failed statement's line in Output with Details (DETAIL, HINT, the statement), the status bar with the line only */
function ConsoleScreen() {
  return (
    <div style={{ height: "100vh", display: "flex", flexDirection: "column" }}>
      <div style={{ position: "relative", flex: 1 }}>
        <ConsolePane
          tabId="errors" target="dev" initialSql={"-- clean up the test tables\ndrop table users;"} connName="[DEV] shop_app" kind="postgres" dialect={dialectOf("postgres")} database="shop_app" schema="public"
          dbList={[]} schemaList={[]} running={false} loadingMore={false} results={[]} activeResult="output"
          output={[
            { ts: "10:24:01", text: "> select count(*) from orders", level: "sql" },
            { ts: "10:24:01", text: "1 row retrieved starting from 1 in 4 ms", level: "info" },
            { ts: "10:24:03", text: "> drop table users", level: "sql" },
            { ts: "10:24:03", text: DROP, level: "error", sql: "drop table users" },
          ]}
          txManual={false} inTx={false}
          onChange={noop} onExecute={noop} onCancel={noop} onSetActiveResult={noop} onCaret={noop} onStatements={noop} onPin={noop} onCloseResult={noop} onFetchMore={noop} onSubmit={async () => {}} onExport={noop} onHistory={noop}
          onTxMode={noop} onCommit={noop} onRollback={noop} onLoadDbs={noop} onLoadSchemas={noop} onSwitchDb={noop} onSwitchSchema={noop} registerApi={noop} onClearOutput={noop} onError={noop} onLoadingChange={noop}
        />
      </div>
      <StatusBar status={DROP} readOnly={false} onUpdate={noop} jobs={[]} />
    </div>
  );
}
export const ConsoleError: S = { name: "Console — error with DETAIL and HINT (dark)", ...themed("dark"), render: () => <ConsoleScreen /> };
export const ConsoleErrorLight: S = { name: "Console — error with DETAIL and HINT (light)", ...themed("light"), render: () => <ConsoleScreen /> };
export const ConsoleErrorDetails: S = { name: "Console — Details open (dark)", ...themed("dark"), render: () => <ConsoleScreen />, play: openDetails };

const rows: QueryResult = {
  columns: [
    { name: "id", typeName: "INT8" },
    { name: "card_brand", typeName: "TEXT" },
    { name: "amount", typeName: "NUMERIC" },
    { name: "status", typeName: "TEXT" },
  ],
  rows: Array.from({ length: 30 }, (_, i) => [1001 + i, ["VISA", "MASTER", "AMEX"][i % 3], (12900 * (i + 1)).toFixed(2), i % 4 ? "paid" : "refunded"]),
  rowsAffected: 0,
  truncated: true,
  elapsedMs: 14,
  hasResultSet: true,
};
/** The result grid: a load-more that failed, with Run again beside its line; the status bar says the line only */
function GridScreen() {
  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 6, padding: 12, maxWidth: 720, minHeight: "100vh", boxSizing: "border-box", background: "var(--ui-bg)" }}>
      <div style={{ position: "relative", height: 280, border: "1px solid var(--ui-border)" }}>
        <ResultGrid result={{ ...rows, moreError: LOAD_MORE }} running={false} loadingMore={false} query="select * from payment_check" onFetchMore={noop} onSubmit={async () => {}} onReload={noop} onCancel={noop} onExport={noop} />
      </div>
      <StatusBar status={LOAD_MORE} readOnly={false} onUpdate={noop} jobs={[]} />
    </div>
  );
}
export const GridLoadMore: S = { name: "Result grid — load more failed (dark)", ...themed("dark"), render: () => <GridScreen /> };
export const GridLoadMoreLight: S = { name: "Result grid — load more failed (light)", ...themed("light"), render: () => <GridScreen /> };
export const GridLoadMoreDetails: S = { name: "Result grid — Details open (dark)", ...themed("dark"), render: () => <GridScreen />, play: openDetails };

/** Test Connection to a server without TLS: the line, Details…, and Allow unencrypted under it */
const LAN = { id: "lan", name: "LAN dev", kind: "postgres", host: "10.0.0.12", port: 5432, user: "dev", database: "lan_app", color: null, hasPassword: true, connected: false, options: { allowPlaintext: false } } as unknown as ConnectionView;
const testConnection = async ({ canvasElement }: { canvasElement: HTMLElement }) => {
  const body = within(canvasElement.ownerDocument.body);
  await userEvent.click(await body.findByRole("button", { name: "Test Connection" }));
  await waitFor(() => expect(body.getByRole("alert")).toBeTruthy(), { timeout: 5000 });
};
export const TestConnection: S = { name: "Data Source — Test Connection failed (dark)", ...themed("dark"), render: () => <ConnectionDialog edit={LAN} onClose={noop} onSaved={noop} />, play: testConnection };
export const TestConnectionLight: S = { name: "Data Source — Test Connection failed (light)", ...themed("light"), render: () => <ConnectionDialog edit={LAN} onClose={noop} onSaved={noop} />, play: testConnection };

/** The Database Explorer: LAN dev can't connect (no TLS): the line under it, Details…, and Allow unencrypted */
const expandLan = async ({ canvasElement }: { canvasElement: HTMLElement }) => {
  const row = await waitFor(() => [...canvasElement.querySelectorAll<HTMLElement>(".ws-explorer.on .tree-node.conn")].find((r) => r.textContent?.includes("LAN dev")) ?? Promise.reject(new Error("no LAN dev yet")), { timeout: 5000 });
  // The others closed, so LAN dev's line is in sight
  const collapse = canvasElement.querySelector<HTMLElement>('.ws-explorer.on [title^="Collapse All"]');
  if (collapse) await userEvent.click(collapse);
  await userEvent.dblClick(row);
  await waitFor(() => expect(canvasElement.querySelector(".tree-status.err .ui-err")).not.toBeNull(), { timeout: 5000 });
};
export const ExplorerError: S = { name: "Database Explorer — connect error (dark)", ...themed("dark"), render: () => <div style={{ height: "100vh" }}><App /></div>, play: expandLan };
export const ExplorerErrorLight: S = { name: "Database Explorer — connect error (light)", ...themed("light"), render: () => <div style={{ height: "100vh" }}><App /></div>, play: expandLan };
