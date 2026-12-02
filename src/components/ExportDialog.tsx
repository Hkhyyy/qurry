import { useEffect, useMemo, useState } from "react";
import { api, type DbKind, type ExportOptions, type ExportPrefs, type ExportPreview, type ExportRows } from "../lib/api";
import { cutIn, dirOf, scopedRows, withExt, type GridRows, type RowsScope } from "../lib/exportRows";
import { cutNotWhole, rerunNotRead, rerunsAsRead } from "../lib/stmtKind";
import { formatOf, FORMATS, type DataFormat } from "../lib/transfer";
import { Button, Checkbox, CodeBlock, confirm, FormGrid, FormSection, Modal, Named, RadioGroup, Select, Table, Td, Text, TextInput, Th } from "../ui";
import { ErrorText } from "./ErrorText";

/** What to export: the source (its query, name, table for SQL INSERT) and, from a grid, its loaded rows and selection */
export interface ExportReq {
  target: string;
  sql: string;
  name: string;
  table: [string, string] | null;
  grid?: GridRows;
  /** The data source's kind, to tell whether All rows may run the statement again (none: the explorer's own SELECT) */
  kind?: DbKind;
}

/** The dialog's answer: format and options, the file (null = the clipboard), open it after, and the rows (null = run the query again) */
export interface ExportChoice {
  format: DataFormat;
  options: ExportOptions;
  path: string | null;
  open: boolean;
  rows: ExportRows | null;
}

const PREVIEW_ROWS = 5;

// What the ⓘs say, once
const REMEMBERED = "Each format keeps its own settings for the next export.";
const FORMAT_INFO: Record<DataFormat, string[]> = {
  csv: ["Comma-separated text, for spreadsheets and other tools."],
  tsv: ["Tab-separated text: pastes into a spreadsheet as cells."],
  xlsx: [
    "Text columns are written as text, so 01012341234 and 01234 keep their leading zeros. Numbers, dates and booleans are written as numbers, dates and booleans.",
    "NULL is an empty cell. A sheet holds 1,048,576 rows; more go on the next sheet.",
  ],
  json: ["An array of objects, one per row. Numbers stay numbers; text and dates are strings; NULL is null."],
  sql: ["One INSERT per row into the table below. Text and dates are quoted, so leading zeros stay."],
  markdown: ["A table for docs, issues and pull requests. A | in a value is escaped."],
};
const ZEROS_INFO = ['Digits that start with 0 (01012341234, 01234) are written as ="01012341234", so Excel keeps them as text.', "Other apps read it as it is, with the = and the quotes."];
const ROWS_INFO = ["All rows runs the query again and writes every row, not only the ones loaded in the grid.", "Selection: the selected cells' rows and columns. Select cells in the grid to use it."];
const TO_INFO = ["Clipboard: up to 64 MB.", "Excel is always a file; to paste into a sheet, export TSV to the clipboard."];
const SEPARATORS: [string, string][] = [
  [",", "Comma  ,"],
  [";", "Semicolon  ;"],
  ["\t", "Tab"],
  ["|", "Pipe  |"],
];

/** A checkbox row of a FormGrid: the label column empty, the ⓘ after the checkbox */
function Check({ label, checked, onChange, info, disabled }: { label: string; checked: boolean; onChange: (v: boolean) => void; info?: string[]; disabled?: boolean }) {
  return (
    <>
      <span />
      <Named about={label} info={info}>
        <Checkbox checked={checked} onChange={onChange} disabled={disabled}>
          {label}
        </Checkbox>
      </Named>
    </>
  );
}

/** The chosen format's own settings */
function FormatFields({ format, o, set, toExcel, source }: { format: DataFormat; o: ExportOptions; set: (p: Partial<ExportOptions>) => void; toExcel: () => void; source: { table: string; sheet: string } }) {
  const delimited = format === "csv" || format === "tsv";
  return (
    <>
      {format === "csv" && (
        <>
          <label>Separator</label>
          <Select value={o.separator} onChange={(e) => set({ separator: e.target.value })}>
            {SEPARATORS.map(([v, l]) => (
              <option key={l} value={v}>
                {l}
              </option>
            ))}
          </Select>
        </>
      )}
      {delimited && (
        <>
          <label>Quote values</label>
          <Select value={o.quote} onChange={(e) => set({ quote: e.target.value as ExportOptions["quote"] })}>
            <option value="needed">When needed</option>
            <option value="always">Always</option>
          </Select>
          <label>Line separator</label>
          <Select value={o.eol} onChange={(e) => set({ eol: e.target.value as ExportOptions["eol"] })}>
            <option value="lf">LF (macOS, Linux)</option>
            <option value="crlf">CRLF (Windows)</option>
          </Select>
        </>
      )}
      {format === "xlsx" && (
        <>
          <label>Sheet name</label>
          <TextInput value={o.sheet} placeholder={source.sheet} onChange={(e) => set({ sheet: e.target.value })} />
        </>
      )}
      {format === "sql" && (
        <>
          <label>Table</label>
          <TextInput value={o.table} placeholder={source.table} onChange={(e) => set({ table: e.target.value })} />
        </>
      )}
      {(delimited || format === "markdown") && (
        <>
          <label>NULL text</label>
          <TextInput value={o.nullText} placeholder="empty" onChange={(e) => set({ nullText: e.target.value })} />
        </>
      )}
      {(delimited || format === "xlsx") && <Check label="Column header" checked={o.header} onChange={(header) => set({ header })} info={format === "xlsx" ? ["Bold, and stays in view while scrolling."] : undefined} />}
      {delimited && <Check label="UTF-8 BOM" checked={o.bom} onChange={(bom) => set({ bom })} info={["Lets Excel on Windows read 한글 and other non-ASCII text. Some tools show it as a stray character at the start."]} />}
      {delimited && (
        <>
          <Check label="Keep leading zeros for Excel" checked={o.leadingZeros} onChange={(leadingZeros) => set({ leadingZeros })} info={ZEROS_INFO} />
          <span />
          <Text as="div" size="sm" tone="muted" className="export-check-hint">
            For a file only Excel opens,{" "}
            <Button variant="link" size="sm" onClick={toExcel}>
              export Excel (.xlsx)
            </Button>{" "}
            instead.
          </Text>
        </>
      )}
      {format === "json" && <Check label="Pretty print" checked={o.pretty} onChange={(pretty) => set({ pretty })} info={["Indented, one key per line. Off: one row per line, smaller."]} />}
      {format === "sql" && <Check label="Multi-row INSERT" checked={o.multiRow} onChange={(multiRow) => set({ multiRow })} info={["One INSERT for up to 1,000 rows: faster to run, harder to edit by hand."]} />}
    </>
  );
}

/** The first rows as the export writes them: the text, or Excel's sheet (text left, numbers, dates and booleans right) */
function Preview({ preview }: { preview: ExportPreview | null }) {
  if (preview?.sheet)
    return (
      <div className="export-preview export-sheet">
        <Table>
          <thead>
            <tr>
              <Th />
              {(preview.sheet[0] ?? []).map((_, j) => (
                <Th key={j}>{String.fromCharCode(65 + (j % 26))}</Th>
              ))}
            </tr>
          </thead>
          <tbody>
            {preview.sheet.map((row, i) => (
              <tr key={i}>
                <Td num muted>
                  {i + 1}
                </Td>
                {row.map((c, j) => (
                  <Td key={j} num={c.kind === "number" || c.kind === "date" || c.kind === "bool"} title={c.text || undefined}>
                    {c.kind === "header" ? <Text strong>{c.text}</Text> : c.text}
                  </Td>
                ))}
              </tr>
            ))}
          </tbody>
        </Table>
      </div>
    );
  return (
    <CodeBlock wrap={false} className="export-preview">
      {preview?.text ?? ""}
    </CodeBlock>
  );
}

/**
 * Export Data (DataGrip's layout): the format list, that format's settings, which rows and where to, and the first rows as they'll
 * be written. A fixed size, so switching the format doesn't move it. Each format's settings, the folder and the choices are kept
 * (settings.json "export", shared with the TUI) when it exports
 */
export function ExportDialog({ req, onExport, onClose }: { req: ExportReq; onExport: (c: ExportChoice) => void; onClose: () => void }) {
  const [prefs, setPrefs] = useState<ExportPrefs | null>(null);
  const [path, setPath] = useState("");
  // Picked with Choose…: the save dialog asked about replacing it already
  const [chosen, setChosen] = useState<string | null>(null);
  // A change (DELETE … RETURNING) or a locking read: All rows would run it again, so only the rows the grid holds
  const [rerun] = useState(() => !req.kind || rerunsAsRead(req.kind, req.sql));
  // Loaded and Selection never write a value the grid holds cut (#243): All rows reads it whole
  const [cut] = useState(() => ({ loaded: cutIn(req.grid ?? null, "loaded"), selection: cutIn(req.grid ?? null, "selection") }));
  const offered = (s: RowsScope) => (s === "all" ? rerun : s === "loaded" ? !!req.grid && !cut.loaded : !!req.grid?.pick && !cut.selection);
  const [scope, setScope] = useState<RowsScope>(() => (["all", "loaded", "selection"] as const).find(offered) ?? "loaded");
  const [sample, setSample] = useState<ExportRows | null>(null);
  const [preview, setPreview] = useState<ExportPreview | null>(null);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    api.exportPrefs().then(
      (p) => (setPrefs(p), setPath(`${p.dir.replace(/\/+$/, "")}/${req.name}.${formatOf(p.format).ext}`)),
      (e) => setErr(String(e)),
    );
    // From the Database Explorer no grid holds rows: read the first ones for the preview
    if (!req.grid)
      api.exportSample(req.target, req.sql).then(
        (r) => setSample({ columns: r.columns, rows: r.rows }),
        (e) => setErr(String(e)),
      );
  }, []);
  const format = prefs?.format ?? "csv";
  const o = prefs?.formats[format];
  const rows = useMemo(() => {
    const r = scopedRows(req.grid ?? null, scope === "all" ? "loaded" : scope) ?? sample;
    return r && { columns: r.columns, rows: r.rows.slice(0, PREVIEW_ROWS) };
  }, [scope, sample]);
  useEffect(() => {
    if (!o || !rows) return;
    let live = true;
    api.exportPreview(req.target, format, o, rows).then(
      (p) => live && setPreview(p),
      (e) => live && setErr(String(e)),
    );
    return () => void (live = false);
  }, [format, o, rows]);

  if (!prefs || !o) return null;
  const clipboard = prefs.clipboard && format !== "xlsx";
  // A change answers the error the dialog shows (a preview that failed is read again)
  const setOpt = (p: Partial<ExportOptions>) => (setErr(null), setPrefs({ ...prefs, formats: { ...prefs.formats, [format]: { ...o, ...p } } }));
  const setFormat = (f: DataFormat) => (setErr(null), setPrefs({ ...prefs, format: f }), setPath(withExt(path, formatOf(f).ext)));
  const pick = req.grid?.pick;
  const source = { table: req.table ? `${req.table[0] ? req.table[0] + "." : ""}${req.table[1]}` : "result", sheet: req.name };

  const choose = async () => {
    const p = await api.pickExportPath(path, format).catch((e) => (setErr(String(e)), null));
    if (p) (setPath(p), setChosen(p));
  };
  const go = async () => {
    const file = clipboard ? null : path.trim();
    if ((!clipboard && !file) || !offered(scope)) return;
    // The core's check of the path (a full path or ~/…): a refused one stays in the dialog with why
    const exists = file ? await api.exportPathExists(file, format).catch((e) => (setErr(String(e)), null)) : false;
    if (exists === null) return;
    if (file && exists && file !== chosen) {
      const name = file.split(/[\\/]/).pop();
      if (!(await confirm({ title: "Replace File", message: `${name} already exists. Replace it?`, okLabel: "Replace", danger: true }))) return;
    }
    api.saveExportPrefs({ ...prefs, dir: (file && dirOf(file)) || prefs.dir }).catch(() => {
      /* Export anyway even if saving fails */
    });
    onExport({ format, options: o, path: file, open: !!file && prefs.openAfter, rows: scopedRows(req.grid ?? null, scope) });
  };
  return (
    <Modal
      title={<>Export {req.name}</>}
      size="xl"
      fixed
      onClose={onClose}
      bodyClassName="export-dialog"
      onKeyDown={(e) => e.key === "Enter" && !(e.target instanceof HTMLSelectElement) && !e.defaultPrevented && (e.preventDefault(), void go())}
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button variant="primary" autoFocus disabled={!offered(scope)} onClick={() => void go()}>
            {clipboard ? "Copy" : "Export"}
          </Button>
        </>
      }
    >
      <div className="export-formats">
        <Text as="div" size="sm" strong className="export-head">
          <Named about="Format" info={[REMEMBERED]}>
            Format
          </Named>
        </Text>
        <RadioGroup list label="Format" value={format} onChange={setFormat} options={FORMATS.map((f) => ({ value: f.id, label: f.label, hint: `.${f.ext}` }))} />
      </div>
      <div className="export-settings">
        <FormGrid labelWidth={110}>
          <FormSection>
            <Named about={formatOf(format).label} info={FORMAT_INFO[format]}>
              {formatOf(format).label}
            </Named>
          </FormSection>
          <FormatFields format={format} o={o} set={setOpt} toExcel={() => setFormat("xlsx")} source={source} />
          <FormSection>Rows</FormSection>
          <label>
            <Named about="Rows" info={[rerun ? ROWS_INFO[0] : rerunNotRead(), ROWS_INFO[1], ...(cut.loaded || cut.selection ? [cutNotWhole()] : [])]}>
              Export
            </Named>
          </label>
          <RadioGroup
            row
            label="Rows"
            value={scope}
            onChange={setScope}
            options={[
              { value: "all", label: "All rows", disabled: !offered("all") },
              { value: "loaded", label: req.grid ? `Loaded · ${req.grid.rows.length.toLocaleString("en-US")}` : "Loaded", disabled: !offered("loaded") },
              { value: "selection", label: pick ? `Selection · ${pick.rows.length} × ${pick.cols.length}` : "Selection", disabled: !offered("selection") },
            ]}
          />
          <FormSection>Output</FormSection>
          <label>
            <Named about="To" info={TO_INFO}>
              To
            </Named>
          </label>
          <RadioGroup
            row
            label="To"
            value={clipboard ? "clip" : "file"}
            onChange={(v) => setPrefs({ ...prefs, clipboard: v === "clip" })}
            options={[
              { value: "file", label: "File" },
              { value: "clip", label: "Clipboard", disabled: format === "xlsx" },
            ]}
          />
          <label>File</label>
          <div className="export-path">
            <TextInput full aria-label="File" value={path} disabled={clipboard} onChange={(e) => (setErr(null), setPath(e.target.value), setChosen(null))} />
            <Button size="sm" disabled={clipboard} onClick={() => void choose()}>
              Choose…
            </Button>
          </div>
          <Check label="Open after export" checked={prefs.openAfter && !clipboard} disabled={clipboard} onChange={(openAfter) => setPrefs({ ...prefs, openAfter })} />
        </FormGrid>
      </div>
      <div className="export-preview-area">
        <Text as="div" size="sm" strong className="export-head">
          Preview
        </Text>
        {err ? <ErrorText error={err} /> : <Preview preview={preview} />}
      </div>
    </Modal>
  );
}
