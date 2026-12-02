import type { Meta, StoryObj } from "@storybook/react-vite";
// Fake backend (the app's ?mock): the dialog's prefs, preview and sample come from it
import "../../lib/mock";
import { ExportDialog, type ExportReq } from "../../components/ExportDialog";
import { inSmallWindow } from "./SmallWindow";

/**
 * Export Data (#241): the format list, that format's settings, rows and output, and the first rows as they'll be written (the
 * mock's preview of the core writer). Each story starts from saved prefs (the mock keeps them in localStorage); the dialog is live,
 * and switching the format keeps each format's settings
 */
const meta: Meta = { title: "GUI/Export Data", parameters: { layout: "fullscreen" } };
export default meta;
type S = StoryObj;
const noop = () => {};

/** A grid of made-up customers (phone numbers and zip codes with leading zeros), 2 rows × phone, zip selected */
const grid: ExportReq["grid"] = {
  columns: [
    { name: "id", typeName: "INT4" },
    { name: "name", typeName: "VARCHAR" },
    { name: "phone", typeName: "VARCHAR" },
    { name: "zip", typeName: "VARCHAR" },
    { name: "joined_on", typeName: "DATE" },
    { name: "memo", typeName: "TEXT" },
  ],
  rows: [
    [1, "김민준", "01012341234", "01234", "2024-03-15", null],
    [2, "이서연", "01098765432", "06236", "2023-11-02", "VIP, prefers delivery after 6 pm; call the front desk first, the gate code changes every month"],
    [3, "박지호", "0212345678", "13529", "2025-01-20", "재구매 고객"],
    [4, "최유나", null, "04524", "2022-07-08", 'Said "thanks"'],
  ],
  pick: { rows: [0, 1], cols: [2, 3] },
  cut: [],
};
const req: ExportReq = { target: "dev", sql: "select * from shop.customer", name: "customer", table: ["shop", "customer"], grid };

/** The prefs a story starts from: the format, and options of it */
const story = (name: string, theme: "dark" | "light", prefs: Record<string, unknown>, r: ExportReq = req): S => ({
  name,
  globals: { theme },
  loaders: [async () => (localStorage.setItem("mock-exportPrefs", JSON.stringify(prefs)), {})],
  render: () => <ExportDialog req={r} onExport={noop} onClose={noop} />,
});
const EXCEL = { format: "xlsx" };
const CSV = { format: "csv", formats: { csv: { leadingZeros: true, bom: true, eol: "crlf" } } };
const SQL = { format: "sql", formats: { sql: { multiRow: true } } };
const JSON_ = { format: "json" };
const CLIP = { format: "tsv", clipboard: true };

export const Excel = story("Excel (.xlsx)", "dark", EXCEL);
export const ExcelLight = story("Excel (.xlsx) (light)", "light", EXCEL);
export const Csv = story("CSV, keep leading zeros", "dark", CSV);
export const CsvLight = story("CSV, keep leading zeros (light)", "light", CSV);
export const Sql = story("SQL INSERT, multi-row", "dark", SQL);
export const SqlLight = story("SQL INSERT, multi-row (light)", "light", SQL);
export const Json = story("JSON", "dark", JSON_);
export const JsonLight = story("JSON (light)", "light", JSON_);
export const Clipboard = story("TSV to the clipboard", "dark", CLIP);
export const ClipboardLight = story("TSV to the clipboard (light)", "light", CLIP);
/** From the Database Explorer: no grid, so All rows only; the preview reads the first rows */
export const FromExplorer = story("From the Database Explorer", "dark", CSV, { target: "dev", sql: "select * from shop.customer", name: "customer", table: ["shop", "customer"] });
export const Small: S = { ...story("CSV, smallest window", "dark", CSV), ...inSmallWindow };
/** A DELETE … RETURNING's result: All rows would run the DELETE again, so it is off (its ⓘ says why) and Loaded is picked */
/** A long memo cut in the grid (row 2): Loaded is off, its ⓘ says why, and All rows (which reads it whole) is picked; the
 *  selection (phone, zip) holds no cut value */
export const CutValues = story("A cut value: All rows only", "dark", CSV, { ...req, grid: { ...grid!, cut: [[1, 5]] } });
export const ChangeResult: S = story("DELETE … RETURNING: loaded rows only", "dark", CSV, { ...req, sql: "delete from shop.customer where id < 5 returning *", kind: "postgres" });
