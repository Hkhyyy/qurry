import type { Meta, StoryObj } from "@storybook/react-vite";
import { useEffect, useState } from "react";
import { expect, fireEvent, userEvent, waitFor, within } from "storybook/test";
// Fake backend (same as the app's ?mock): returns fixed data for the commands screens call
import "../../lib/mock";
import { monaco } from "../../lib/monaco";
import App from "../../App";
import { ResultTabsField, SettingsDialog, type SettingsPage } from "../../features/settings/SettingsDialog";
import { askTextChoice } from "../../lib/dialogs";
import { setFont } from "../../lib/prefs";
import { setTabLimit } from "../../lib/tabLimit";
import { BUILT_IN, previewTheme, saveCustomTheme, setThemeSync } from "../../lib/theme";
import { dialectOf, type ConnectionView, type QueryResult, type SearchScope } from "../../lib/api";
import type { GridStatus, StatusItemId } from "../../lib/shared";
import { ConnectionDialog } from "../../components/ConnectionDialog";
import { ConsolePane, SPLITTER_FAILED, type OutputLine } from "../../components/ConsolePane";
import type { StmtMark } from "../../lib/stmtMark";
import { CopyRowsDialog, GenerateDataDialog } from "../../components/DataTools";
import { DbaReport } from "../../components/DbaReport";
import { ErdView } from "../../components/ErdView";
import { FindPanel, FullTextSearchDialog, type FindRun } from "../../components/FullTextSearch";
import { HistoryDialog } from "../../components/HistoryDialog";
import { KeymapDialog } from "../../components/KeymapDialog";
import { MigrateView } from "../../components/MigrateView";
import { NewObjectDialog, TableDesigner } from "../../components/ObjectEditors";
import { ProductionLog } from "../../components/ProductionLog";
import { RagView } from "../../components/RagView";
import { RedisBrowser } from "../../components/RedisBrowser";
import { ResultChart } from "../../components/ResultChart";
import { ResultGrid } from "../../components/ResultGrid";
import { SqlBlock } from "../../components/SqlBlock";
import { SchemaTree } from "../../components/SchemaTree";
import { SearchEverywhere, type SeTab } from "../../components/SearchEverywhere";
import { TableEditor } from "../../components/TableEditor";
import { TableStructureView } from "../../components/TableStructure";
import { Switcher } from "../../components/Switcher";
import { ExportDialog } from "../../components/ExportDialog";
import { BackupDialog, ImportDialog } from "../../components/Transfer";
import { TextDialog } from "../../components/TextDialog";
import { UpdateDialog } from "../../components/UpdateDialog";
import { WorkspaceBar } from "../../components/WorkspaceBar";
import { StatusBar } from "../../features/settings/StatusBar";
import { useConnActions } from "../../features/conns/useConnActions";
import { ConfirmHost, Menu, TabItem, TabStrip, Text, Toasts } from "..";
import { ReconnectToasts, ReconnectToastView } from "../../components/ReconnectToasts";
import { cancelReconnect, useReconnect, waitingToast, type ReconnectToast } from "../../lib/reconnect";
import { ThemeEditorArea } from "../../features/settings/ThemeImages";
import { ConsoleIcon, ReportIcon, TabIcon, TableIcon } from "../icons";
import { inSmallWindow } from "./SmallWindow";
import { BackgroundWindow, InEditor, SAMPLE_BACKGROUND, SAMPLE_CORNER, SplitWindow } from "./BackgroundWindow";
import { MOCK_IMAGES } from "../../lib/mock";
import { newBackgroundSlot, type ThemeImages } from "../../lib/themeImages";

/** Screens: real screen components with fake data (same data as the app's ?mock). Buttons are clickable */
const meta: Meta = { title: "GUI/5 Screens", parameters: { layout: "fullscreen" } };
export default meta;
type S = StoryObj;

const conn = (id: string, name: string, kind: string, color: string | null, extra: Partial<ConnectionView> = {}) =>
  ({ id, name, kind, host: "db.example.com", port: kind === "mysql" ? 3306 : 5432, user: "app", database: "shop_app", color, hasPassword: true, connected: true, ...extra }) as ConnectionView;
const DEV = conn("dev", "[DEV] shop_app", "postgres", "#5f5b24");
const PROD = conn("prod", "[PROD] shop_app", "postgres", "#6e2a2a", { options: { confirmChanges: true } } as Partial<ConnectionView>);
const STAGE = conn("stage", "[STAGE] shop_app", "postgres", "#28406e");
const REDIS = conn("rd", "[Redis] cache", "redis", "#6e2a2a", { database: "0" });
const CONNS = [DEV, PROD, STAGE, REDIS];
const noop = () => {};

const sales: QueryResult = {
  columns: [
    { name: "region", typeName: "TEXT" },
    { name: "month", typeName: "DATE" },
    { name: "orders", typeName: "INT8" },
    { name: "revenue", typeName: "NUMERIC" },
  ],
  rows: ["Seoul", "Busan", "Incheon", "Daegu"].flatMap((r, i) =>
    ["2026-07-01", "2026-08-01", "2026-09-01", "2026-10-01"].map((m, j) => [r, m, 120 - i * 20 + j * 7, ((4 - i) * 12000 + j * 1500).toFixed(2)]),
  ),
  rowsAffected: 0,
  truncated: false,
  elapsedMs: 12,
  hasResultSet: true,
};

const Frame = ({ children, h = 560 }: { children: React.ReactNode; h?: number }) => <div style={{ height: h, display: "flex", flexDirection: "column", border: "1px solid var(--ui-border)" }}>{children}</div>;

/** Whole app (explorer · tabs · console). Right-click the explorer, ⇧⌘A for Find Action, ⌘↩ in the console to run */
export const FullApp: S = { name: "App (whole window)", render: () => <div style={{ height: "100vh" }}><App /></div> };

/** Database Explorer (#281): every shown PostgreSQL database has its "n of m" schema count without being expanded, read once on
 *  connect (again on Refresh, a reconnect or a schema change through Qurry). shop_app_test is hidden by the scope: neither listed nor
 *  read. postgres shows only public, so 1 of 3; a click on a count opens Manage Shown Schemas on that database */
export const ExplorerSchemaCounts: S = {
  name: "Database Explorer — schema counts",
  render: () => (
    <div className="ws-explorer on" style={{ width: 320, height: 240 }}>
      <div className="tree" tabIndex={0} data-tree="1">
        <div className="tree-content">
          <SchemaTree conn={{ ...DEV, scope: { databases: ["postgres", "shop_app"], schemas: { postgres: ["public"] } } }} filter="" showSystem={false} onActivate={noop} onMenu={noop} onScopeChange={noop} />
        </div>
      </div>
    </div>
  ),
};

/** Database Explorer, several nodes: ⌘-click two tables, then right-click one. Go to DDL, Edit Data, Copy Name / Reference, Drop… and
 *  Refresh run for both; the commands for one node are greyed out (their tooltip: click a node without ⌘ or ⇧). ⇧-click selects a range */
export const ExplorerSeveral: S = {
  name: "Database Explorer — several selected",
  render: () => <div style={{ height: "100vh" }}><App /></div>,
  play: async ({ canvasElement }) => {
    const row = (name: string) => canvasElement.querySelector<HTMLElement>(`.ws-explorer.on [data-node="dev|shop_app|public|${name}"]`)!;
    await waitFor(() => expect(row("users")).toBeTruthy(), { timeout: 5000 });
    await userEvent.click(row("contracts"));
    // ⌘-click (⌃-click off macOS)
    fireEvent.mouseDown(row("users"), navigator.platform.includes("Mac") ? { metaKey: true } : { ctrlKey: true });
    const r = row("users").getBoundingClientRect();
    fireEvent.contextMenu(row("users"), { clientX: r.left + 120, clientY: r.bottom });
  },
};

/** Settings: a tree of pages on the left (DataGrip's settings tree: ↑↓, → opens a parent then goes to its first page, ← closes it or goes
 *  to the parent, Home / End), one page on the right. The dialog keeps one size on every page; it opens on the last page used */
const settingsPage = (page: SettingsPage, theme: "dark" | "light" = "dark"): S => ({
  globals: { theme },
  render: () => <SettingsDialog initialPage={page} onClose={noop} onUpdate={noop} onChannel={noop} />,
});
/** Settings › Appearance: theme, editor and grid fonts */
export const Settings: S = { ...settingsPage("appearance"), name: "Settings — Appearance" };
/** Settings › Appearance › Console: SQL keywords' case as you type and in Reformat Code (shared with the TUI) */
export const SettingsConsole: S = { ...settingsPage("console"), name: "Settings — Console" };
/** Settings › Appearance › Data grid: alignment per value class and the status bar items (shared with the TUI) */
export const SettingsDataGrid: S = { ...settingsPage("grid"), name: "Settings — Data grid" };
/** Settings › Appearance › Editor tabs (#246): Tab limit, off by default (no tab is ever closed for you), or how many tabs a pane keeps;
 *  past it the pane's least recently used unpinned tab closes (DataGrip's Editor Tabs › Tab limit, which is on at 10 there). GUI only */
export const SettingsEditorTabs: S = { ...settingsPage("tabs"), name: "Settings — Editor tabs" };
export const SettingsEditorTabsLight: S = { ...settingsPage("tabs", "light"), name: "Settings — Editor tabs (light)" };
export const SettingsEditorTabsOn: S = { ...settingsPage("tabs"), name: "Settings — Editor tabs: limit 3", beforeEach: () => void setTabLimit(3) };
export const SettingsEditorTabsOnLight: S = { ...settingsPage("tabs", "light"), name: "Settings — Editor tabs: limit 3 (light)", beforeEach: () => void setTabLimit(3) };
/** Settings › Updates: the automatic check, Check Now, the project page on GitHub and the update channel (shared with the TUI) */
export const SettingsUpdates: S = { ...settingsPage("updates"), name: "Settings — Updates" };
export const SettingsUpdatesLight: S = { ...settingsPage("updates", "light"), name: "Settings — Updates (light)" };
/** Settings › Passwords: where the password file's key is kept (the config folder or the system keychain) */
export const SettingsPasswords: S = { ...settingsPage("passwords"), name: "Settings — Passwords" };
/** Editor / Grid font: each family is picked from a drop-down of the installed fonts (search, "Monospaced only" on by default, the default
 * entry first), sizes in px. A saved family that isn't installed stays on top of the list marked "(not installed)" and renders with the
 * default monospace. The choice is saved like in the app; preview.tsx resets it before every story. The drop-down is the ui kit's
 * PopupList in select mode (search box on top, fixed height), the same list as ComboBox's (GUI/3 Organisms › List popup) */
export const SettingsFonts: S = {
  name: "Settings — Fonts (font not installed)",
  render: () => <SettingsDialog initialPage="appearance" onClose={noop} onUpdate={noop} onChannel={noop} />,
  play: async ({ canvasElement }) => {
    setFont("grid", { family: "No Such Mono" });
    await userEvent.click(await within(canvasElement.ownerDocument.body).findByRole("combobox", { name: "Grid font family" }));
  },
};
/** "Add Font File…" under the list (not in DataGrip) copies a .ttf / .otf / .woff / .woff2 into Qurry's fonts folder and picks it (the
 * mock adds "Fira Code"). Added fonts come first, marked "custom", whatever "Monospaced only" says; − removes one (asks first; a picker
 * set to it goes back to the default). Here a font is added from the grid font picker, which is then opened again */
export const SettingsFontsCustom: S = {
  name: "Settings — Fonts (added font file)",
  render: () => <SettingsDialog initialPage="appearance" onClose={noop} onUpdate={noop} onChannel={noop} />,
  play: async ({ canvasElement }) => {
    const body = within(canvasElement.ownerDocument.body);
    const field = await body.findByRole("combobox", { name: "Grid font family" });
    await userEvent.click(field);
    await userEvent.click(await body.findByRole("button", { name: "Add Font File…" }));
    await waitFor(() => expect(field.textContent).toMatch(/Fira Code/));
    await userEvent.click(field);
  },
};

/** Settings › Appearance › Console › Result tabs (#151): unpinned result tabs kept per console, 10 by default (shared with the TUI's ⌃k › Result Tabs…); what it
 *  does is in its ⓘ. A value that isn't 1 or more says so and isn't saved */
const ResultTabsForm = () => (
  <div className="settings-form" style={{ width: 520 }}>
    <ResultTabsField />
  </div>
);
export const SettingsResultTabs: S = { name: "Settings — Result tabs", render: () => <ResultTabsForm /> };
export const SettingsResultTabsInvalid: S = {
  name: "Settings — Result tabs: 0",
  render: () => <ResultTabsForm />,
  play: async ({ canvasElement }) => {
    const c = within(canvasElement);
    const field = await c.findByRole("spinbutton", { name: "Result tabs" });
    await userEvent.type(field, "{backspace}{backspace}0");
    await c.findByText("Enter 1 or more.");
  },
};
/** Settings › Appearance › Theme with Sync with OS on: a dark and a light theme of the user's choice (here One Dark and Solarized Light),
 *  shared with the TUI, which picks between them by its terminal's background */
export const SettingsThemeSync: S = {
  name: "Settings — Theme: Sync with OS",
  render: () => <SettingsDialog initialPage="appearance" onClose={noop} onUpdate={noop} onChannel={noop} />,
  play: async ({ canvasElement }) => {
    const body = within(canvasElement.ownerDocument.body);
    await setThemeSync({ dark: "one-dark", light: "solarized-light" });
    await userEvent.click(await body.findByRole("checkbox", { name: "Sync with OS" }));
  },
};
/** Settings › Appearance › Theme › Edit Colors…: a custom theme from any built-in (or custom) one. Basic colors, the rest under "Advanced
 *  colors"; a compact row per color (name, picker, hex, ↺ back to the base's), so the preview gets most of the width. The whole window
 *  draws the colors being edited, the preview shows every state, and pointing at a color's name says what it colors above the preview and
 *  outlines what draws it (here Comment, set too dark: its contrast warning shows under it and in the header, and it is saved with the
 *  warning if asked, never changed). Import… / Export… read and write a small JSON file */
export const SettingsThemeEditor: S = {
  name: "Settings — Theme editor",
  render: () => <SettingsDialog initialPage="theme" onClose={noop} onUpdate={noop} onChannel={noop} />,
  play: async ({ canvasElement }) => {
    const body = within(canvasElement.ownerDocument.body);
    await userEvent.selectOptions(await body.findByRole("combobox", { name: "Based on" }), "dracula");
    const hex = await body.findByRole("textbox", { name: "Comment hex" });
    await userEvent.clear(hex);
    await userEvent.type(hex, "#3d4053");
    await userEvent.type(await body.findByRole("textbox", { name: "Theme name" }), "Dracula (mine)");
    await userEvent.hover(canvasElement.ownerDocument.querySelector('[data-token="comment"] .theme-token-label')!);
  },
};
/** Quick Switch Theme (⌃`, as DataGrip's): the built-in themes, custom ones (marked), Sync with OS with its pair, and Edit Colors…; drag
 *  its title to move it */
export const QuickSwitchTheme: S = {
  name: "Quick Switch Theme",
  render: () => <App />,
  play: async ({ canvasElement }) => {
    await saveCustomTheme({ id: "", name: "Night shift", base: "dracula", colors: { bg: "#1d1e26", accent: "#9580ff" } }).catch(() => {});
    const body = within(canvasElement.ownerDocument.body);
    await body.findAllByText("[DEV] shop_app");
    fireEvent.keyDown(canvasElement.ownerDocument.body, { key: "`", code: "Backquote", ctrlKey: true });
  },
};

/** Theme images (#202). A custom theme carries up to two images (PNG, JPEG, WebP or GIF, each
 *  copied into the config folder), in two independent slots of the section over the editor's preview, each optional, both can be on:
 *  Background, drawn as it is (DataGrip's Set Background Image, 15% by default) behind the SQL editor and the result grid only; a mark
 *  on its slider shows the opacity up to which every color keeps its contrast minimum over the image's lightest and darkest pixels
 *  (0–3% in the built-in themes, 20% in High contrast), and above it the colors that fall below are counted (listed in Opacity's ⓘ),
 *  saved with their warning, never changed. Corner, scaled down (10–40% of the window's height) in front of the window, 16 px from the
 *  edges, under every menu, dialog, toast and popup; clicks pass through it; no contrast warning (it is placed on purpose). A slot
 *  without an image is one line (Choose…). The images apply live to the window behind Settings; hold Peek (or Space on it) to fade
 *  Settings and see it. GIF and animated WebP play in either slot, and stop on their first frame while Reduce motion is on or the
 *  window isn't active: in Storybook it plays once the canvas has focus (click into it), and the Reduce motion control stands in for
 *  the system setting. GUI only: the TUI keeps the field and never draws it (a terminal draws characters; its own background image shows
 *  there). The images are the mock's made-up ones (src/lib/mock-images) */
const bgEditor = (initial: ThemeImages): S => ({ render: () => <InEditor initial={initial} /> });
const motion = { args: { reduceMotion: false }, argTypes: { reduceMotion: { control: "boolean", name: "Reduce motion" } } };
const bgWindow = (theme: string, images: ThemeImages): S => ({
  ...motion,
  globals: { theme },
  render: (args) => <BackgroundWindow images={images} still={!!(args as { reduceMotion?: boolean }).reduceMotion} />,
});
const BOTH: ThemeImages = { background: SAMPLE_BACKGROUND, corner: SAMPLE_CORNER };
const BG: ThemeImages = { background: SAMPLE_BACKGROUND };
const CORNER: ThemeImages = { corner: SAMPLE_CORNER };
export const ThemeImagesEditor = bgEditor(BOTH);
export const ThemeImagesEditorBackgroundOnly = bgEditor(BG);
export const ThemeImagesEditorNoImages = bgEditor({});
/** A saved custom theme in the smallest window (#204): the action row (Import…, Export…, Reset to base, Delete, the name, Save, Save as
 *  new theme) wraps and nothing is cut. Save, which replaces the theme, is the primary button, as OK does it; Save as new theme makes a
 *  copy. OK saves the changes, as DataGrip's (Esc and × ask to discard them) */
/** Started from a built-in theme (Dark): the Images header says the images are saved with a new custom theme (its ⓘ: OK saves these
 *  edits as one and picks it); a background image picked here. There is no Save (nothing to replace): Save as new theme is the primary
 *  button. A saved custom theme being changed has no such line, and Save is its primary button */
export const ThemeImagesEditorFromBuiltIn: S = {
  render: () => <SettingsDialog initialPage="theme" onClose={noop} onUpdate={noop} onChannel={noop} />,
  play: async ({ canvasElement }) => {
    const body = within(canvasElement.ownerDocument.body);
    await userEvent.click(await body.findByRole("button", { name: "Choose Background image" }));
  },
};
/** Play, per slot (when its animated image plays: While focused, the default, or Always), shown in a slot while its image is animated:
 *  here the Corner's GIF plays always and the Background's PNG has none; its ⓘ: battery, and Reduce motion shows the first frame either
 *  way */
export const ThemeImagesEditorPlay: S = {
  ...bgEditor({ background: SAMPLE_BACKGROUND, corner: { ...SAMPLE_CORNER, play: "always" } }),
  play: async ({ canvasElement }) => {
    await within(canvasElement.ownerDocument.body).findByRole("combobox", { name: "Corner play" });
  },
};
export const ThemeEditorSavedSmallWindow: S = { ...bgEditor({}), ...inSmallWindow };
/** Peek held: Settings fades and the window behind it shows the images as they are now */
export const ThemeImagesEditorPeek: S = {
  ...bgEditor(BOTH),
  play: async ({ canvasElement }) => {
    const peek = await within(canvasElement.ownerDocument.body).findByRole("button", { name: "Peek" });
    fireEvent.pointerDown(peek, { button: 0 });
  },
};
export const ThemeImagesBothDark = bgWindow("dark", BOTH);
export const ThemeImagesBackgroundDark = bgWindow("dark", BG);
export const ThemeImagesBackgroundLight = bgWindow("light", BG);
export const ThemeImagesBackgroundHighContrast = bgWindow("hc", BG);
/** An animated image in the Background (tiled): it plays, and stops on its first frame with Reduce motion or when the window isn't active */
export const ThemeImagesBackgroundAnimated = bgWindow("dark", { background: { ...newBackgroundSlot(MOCK_IMAGES.beacon), fill: "tile" } });
export const ThemeImagesCornerDark = bgWindow("dark", CORNER);
export const ThemeImagesCornerLight = bgWindow("light", { corner: { ...SAMPLE_CORNER, corner: "left top" } });
export const ThemeImagesCornerHighContrast = bgWindow("hc", { corner: { ...SAMPLE_CORNER, size: 35 } });
/** A table tab and a console with a Background image, the grid's colors drawn as tints over it (#205): the odd-row stripe at 50%, the
 *  header, row numbers and the pinned column at 85%, the selection and the edited, new and deleted rows at 70%, so the image shows
 *  behind the data. "Before" draws the grid as before #205 (opaque but for the odd rows) to compare; the "Tints (#205)" control
 *  switches it in any of these stories (story-only, not an app setting). Without an image nothing changes */
const tintArgs = { args: { tints: true }, argTypes: { tints: { control: "boolean", name: "Tints (#205)" } } };
const STRONG: ThemeImages = { background: { ...SAMPLE_BACKGROUND, opacity: 35 } };
const tinted = (theme: string, view: "table" | "console", images: ThemeImages, tints = true): S => ({
  ...tintArgs,
  args: { tints },
  globals: { theme },
  render: (args) => <BackgroundWindow view={view} images={images} menu={false} tints={(args as { tints?: boolean }).tints !== false} />,
});
export const ThemeImagesTableAfter = tinted("dark", "table", STRONG);
export const ThemeImagesTableBefore = tinted("dark", "table", STRONG, false);
export const ThemeImagesTableLight = tinted("light", "table", STRONG);
export const ThemeImagesTableNoImage = tinted("dark", "table", {});
export const ThemeImagesConsoleAfter = tinted("dark", "console", STRONG);
export const ThemeImagesConsoleBefore = tinted("dark", "console", STRONG, false);
/** The Background's span, four tables split 2×2: "Whole editor area" (the default) draws one picture behind all of them, "Each pane"
 *  one in each table. A theme saved without it (0.3.5-beta.1) spans the area */
const SPLIT_AREA: ThemeImages = { background: { ...SAMPLE_BACKGROUND, opacity: 35 } };
export const ThemeImagesSplitArea: S = { globals: { theme: "dark" }, render: () => <SplitWindow images={SPLIT_AREA} /> };
export const ThemeImagesSplitPane: S = { globals: { theme: "dark" }, render: () => <SplitWindow images={{ background: { ...SPLIT_AREA.background!, span: "pane" } }} /> };
/** The editor's Span control (Background › Span), in a custom theme with a Background image */
export const ThemeImagesEditorSpan: S = {
  ...bgEditor({ background: SAMPLE_BACKGROUND }),
  play: async ({ canvasElement }) => {
    await within(canvasElement.ownerDocument.body).findByRole("combobox", { name: "Span" });
  },
};

/** Settings › Keymap: every menu, toolbar and Find Action command by scope (Global, Database Explorer, Query Console, Data Grid), "none" where it has no key yet */
export const SettingsKeymap: S = { name: "Settings — Keymap", render: () => <SettingsDialog initialPage="keymap" onClose={noop} onUpdate={noop} onChannel={noop} /> };

export const NewDataSource: S = { name: "Data Source — new", render: () => <ConnectionDialog onClose={noop} onSaved={noop} /> };
/** A new data source's Schemas tab lists its databases with the form's settings before it is saved (as Test Connection connects) */
export const NewDataSourceSchemas: S = {
  name: "Data Source — new, Schemas tab",
  render: () => <ConnectionDialog onClose={noop} onSaved={noop} />,
  play: async ({ canvasElement }) => {
    const body = within(canvasElement.ownerDocument.body);
    await userEvent.click(body.getByRole("tab", { name: /^Schemas/ }));
    await userEvent.click((await body.findByText("shop_app_test")).closest("label")!);
  },
};
/** …while it connects through an AWS SSM instance that doesn't answer: the elapsed time and Cancel Listing (Esc) */
export const NewDataSourceSchemasConnecting: S = {
  name: "Data Source — new, Schemas tab connecting",
  render: () => <ConnectionDialog onClose={noop} onSaved={noop} />,
  play: async ({ canvasElement }) => {
    const body = within(canvasElement.ownerDocument.body);
    await userEvent.click(body.getByRole("tab", { name: /SSH\/SSL/ }));
    await userEvent.selectOptions(body.getByRole("combobox", { name: "Tunnel" }), "ssm");
    await userEvent.type(body.getByRole("textbox", { name: "Instance id" }), "i-00000000000000000");
    await userEvent.click(body.getByRole("tab", { name: /^Schemas/ }));
  },
};
export const EditDataSource: S = { name: "Data Source — edit (SSH)", render: () => <ConnectionDialog edit={{ ...PROD, ssh: { enabled: true, host: "bastion.example.com", port: 22, user: "ec2-user", auth: "key", keyPath: "~/.ssh/id_ed25519" } } as ConnectionView} onClose={noop} onSaved={noop} /> };
/** General tab with a password command (#177): the ⓘ says what it runs, Reuse for keeps its output 600 s, Password is off */
const passwordCommand = (theme: "dark" | "light" | "hc"): S => ({
  name: `Data Source — password command (${theme === "hc" ? "high contrast" : theme})`,
  globals: { theme },
  render: () => (
    <ConnectionDialog
      edit={
        {
          ...PROD,
          host: "orders.cluster-abc.ap-northeast-2.rds.amazonaws.com",
          user: "app_iam",
          passwordCommand: "/opt/homebrew/bin/aws rds generate-db-auth-token --hostname %HOSTNAME% --port %PORT% --username %USERNAME% --region ap-northeast-2",
          passwordReuseSecs: 600,
        } as ConnectionView
      }
      onClose={noop}
      onSaved={noop}
    />
  ),
});
export const PasswordCommandDark = passwordCommand("dark");
export const PasswordCommandLight = passwordCommand("light");
export const PasswordCommandHc = passwordCommand("hc");
/** SSH/SSL tab with Tunnel = AWS SSM: profile · region · instance id. Test Connection answers "(via AWS SSM i-…)" */
export const EditDataSourceSsm: S = {
  name: "Data Source — edit (AWS SSM)",
  render: () => (
    <ConnectionDialog
      edit={{ ...PROD, host: "orders.cluster-abc.ap-northeast-2.rds.amazonaws.com", ssm: { enabled: true, profile: "prod", region: "ap-northeast-2", target: "i-0123456789abcdef0" } } as ConnectionView}
      onClose={noop}
      onSaved={noop}
    />
  ),
  play: async ({ canvasElement }) => {
    await userEvent.click(within(canvasElement.ownerDocument.body).getByRole("tab", { name: /SSH\/SSL/ }));
  },
};
/** An SSM Test Connection that is still starting (the instance never answers): elapsed time and Cancel Test, which stops the session */
export const EditDataSourceSsmTesting: S = {
  name: "Data Source — AWS SSM test running",
  render: () => (
    <ConnectionDialog
      edit={{ ...PROD, host: "orders.cluster-abc.ap-northeast-2.rds.amazonaws.com", ssm: { enabled: true, profile: "prod", region: "ap-northeast-2", target: "i-00000000000000000" } } as ConnectionView}
      onClose={noop}
      onSaved={noop}
    />
  ),
  play: async ({ canvasElement }) => {
    const body = within(canvasElement.ownerDocument.body);
    await userEvent.click(body.getByRole("tab", { name: /SSH\/SSL/ }));
    await userEvent.click(body.getByRole("button", { name: "Test Connection" }));
  },
};
/** A failed SSM Test Connection with a long message (no Session Manager plugin): the body scrolls so its last line, what to do, shows */
export const EditDataSourceSsmError: S = {
  name: "Data Source — AWS SSM test error",
  render: () => (
    <ConnectionDialog
      edit={{ ...PROD, host: "orders.cluster-abc.ap-northeast-2.rds.amazonaws.com", ssm: { enabled: true, profile: "prod", region: "ap-northeast-2", target: "i-0000000000000dead" } } as ConnectionView}
      onClose={noop}
      onSaved={noop}
    />
  ),
  play: async ({ canvasElement }) => {
    const body = within(canvasElement.ownerDocument.body);
    await userEvent.click(body.getByRole("tab", { name: /SSH\/SSL/ }));
    await userEvent.click(body.getByRole("button", { name: "Test Connection" }));
  },
};

/** Options › MCP: whether AI tools may read the admin reports (dba_report) of a Production source, off by default; elsewhere the
 * row is disabled and says why (not Production: checked, as they always may; MCP Off: AI tools don't see the source) */
const adminReports = (name: string, theme: "dark" | "light", c: ConnectionView): S => ({
  name: `Data Source — admin reports for AI tools, ${name} (${theme})`,
  globals: { theme },
  render: () => <ConnectionDialog edit={c} onClose={noop} onSaved={noop} />,
  play: async ({ canvasElement }) => {
    await userEvent.click(within(canvasElement.ownerDocument.body).getByRole("tab", { name: "Options" }));
  },
});
const withOptions = (c: ConnectionView, options: ConnectionView["options"]) => ({ ...c, options: { ...c.options, ...options } }) as ConnectionView;
const REPORTS_OFF = withOptions(PROD, { mcp: "read" });
const REPORTS_ON = withOptions(PROD, { mcp: "read", mcpDbaReports: true });
const REPORTS_DEV = withOptions(DEV, { mcp: "read" });
const REPORTS_MCP_OFF = withOptions(PROD, { mcp: "off" });
export const AdminReportsOffDark = adminReports("Production, off", "dark", REPORTS_OFF);
export const AdminReportsOffLight = adminReports("Production, off", "light", REPORTS_OFF);
export const AdminReportsOnDark = adminReports("Production, on", "dark", REPORTS_ON);
export const AdminReportsOnLight = adminReports("Production, on", "light", REPORTS_ON);
export const AdminReportsNotProductionDark = adminReports("not Production", "dark", REPORTS_DEV);
export const AdminReportsNotProductionLight = adminReports("not Production", "light", REPORTS_DEV);
export const AdminReportsMcpOffDark = adminReports("MCP Off", "dark", REPORTS_MCP_OFF);
export const AdminReportsMcpOffLight = adminReports("MCP Off", "light", REPORTS_MCP_OFF);

export const TableNew: S = { name: "New Table", render: () => <TableDesigner target="dev" conn={DEV} schema="public" onDone={noop} onOpenConsole={noop} onClose={noop} /> };
export const TableModify: S = { name: "Modify Table (⌘F6)", render: () => <TableDesigner target="dev" conn={DEV} schema="public" table="customers" onDone={noop} onOpenConsole={noop} onClose={noop} /> };
/** A column's type is a ComboBox: the suggestions for the data source's database open right under the field (typing "int" here
 * filters them, prefix matches first); any other type can be typed. ⎋ closes the list, not the dialog */
export const TableModifyTypes: S = {
  name: "Modify Table — column type suggestions",
  render: () => <TableDesigner target="dev" conn={DEV} schema="public" table="customers" onDone={noop} onOpenConsole={noop} onClose={noop} />,
  play: async ({ canvasElement }) => {
    const field = await within(canvasElement.ownerDocument.body).findByRole("combobox", { name: "Type of org_id" });
    await userEvent.clear(field);
    await userEvent.type(field, "int");
  },
};
export const NewView: S = { name: "New View", render: () => <NewObjectDialog kind="view" target="dev" conn={DEV} schema="public" onDone={noop} onOpenConsole={noop} onClose={noop} /> };
export const NewDatabase: S = { name: "New Database", render: () => <NewObjectDialog kind="database" target="dev" conn={DEV} schema="public" onDone={noop} onOpenConsole={noop} onClose={noop} /> };

export const ProdLog: S = { name: "Production Log", render: () => <ProductionLog connId={null} kindOf={() => "postgres"} onOpenUndo={noop} onClose={noop} /> };
export const GenerateData: S = { name: "Generate Test Data", render: () => <GenerateDataDialog target="dev" schema="public" table="orders" onDone={noop} onClose={noop} /> };
export const CopyRows: S = { name: "Copy Related Rows", render: () => <CopyRowsDialog source="prod" schema="public" table="users" conn={PROD} conns={CONNS} onDone={noop} onClose={noop} /> };

/** The table tab's WHERE field completes like the console (the field as `SELECT * FROM public.users WHERE …`): the table's columns
 * first, then tables and keywords; ↑↓ PgUp PgDn move, ↩ / ⇥ pick, ⎋ closes the list, then resets the field */
/** The mock's public.users columns (what the WHERE field completes against) */
const users: QueryResult = {
  columns: [
    { name: "id", typeName: "INT8" },
    { name: "user_name", typeName: "VARCHAR" },
  ],
  rows: Array.from({ length: 12 }, (_, i) => [i + 1, `user_${i + 1}`]),
  rowsAffected: 0,
  truncated: false,
  elapsedMs: 8,
  hasResultSet: true,
};
export const TableFilterCompletion: S = {
  name: "Table data — WHERE completion",
  render: () => (
    <Frame h={360}>
      <TableEditor
        where=""
        orderBy=""
        running={false}
        error={null}
        result={users}
        query="SELECT * FROM public.users"
        loadingMore={false}
        completion={{ target: "dev", schema: "public", table: "users", db: "shop_app", mysql: false }}
        onApply={noop}
        onCancel={noop}
        onFetchMore={noop}
        onSubmit={async () => {}}
        onExportCsv={noop}
        onDdl={noop}
        onCopyQueryToConsole={noop}
      />
    </Frame>
  ),
  play: async ({ canvasElement }) => {
    const field = await within(canvasElement).findByRole("combobox", { name: "WHERE" });
    await userEvent.type(field, "id > 1 and u");
  },
};

/** The WHERE field pairs quotes and brackets as the console does (and the TUI's w / o inputs): typed `name in ('a` reads `name in ('a')` */
export const TableFilterPairs: S = {
  name: "Table data — WHERE quotes and brackets",
  render: () => (
    <Frame h={360}>
      <TableEditor
        where=""
        orderBy=""
        running={false}
        error={null}
        result={users}
        query="SELECT * FROM public.users"
        loadingMore={false}
        dialect={dialectOf("postgres")}
        onApply={noop}
        onCancel={noop}
        onFetchMore={noop}
        onSubmit={async () => {}}
        onExportCsv={noop}
        onDdl={noop}
        onCopyQueryToConsole={noop}
      />
    </Frame>
  ),
  play: async ({ canvasElement }) => {
    const field = await within(canvasElement).findByRole<HTMLInputElement>("combobox", { name: "WHERE" });
    await userEvent.type(field, "user_name in ('a', 'b");
    await waitFor(() => expect(field.value).toBe("user_name in ('a', 'b')"));
  },
};

/** #136: the WHERE / ORDER BY fields drawn in the console's colors (qurry_shared::highlight): keywords — word operators IN, IS, NOT,
 * NULL, AND, OR, LIKE, BETWEEN too — functions, numbers, strings and comments; `=`, `<` and names in the text color */
const ColoredFilter = (p: { where: string; orderBy: string }) => (
  <Frame h={300}>
    <TableEditor
      where={p.where}
      orderBy={p.orderBy}
      running={false}
      error={null}
      result={users}
      query="SELECT * FROM public.users"
      loadingMore={false}
      dialect={dialectOf("postgres")}
      completion={{ target: "dev", schema: "public", table: "users", db: "shop_app", mysql: false }}
      onApply={noop}
      onCancel={noop}
      onFetchMore={noop}
      onSubmit={async () => {}}
      onExportCsv={noop}
      onDdl={noop}
      onCopyQueryToConsole={noop}
    />
  </Frame>
);
const filterField = async (c: HTMLElement, kw: string) => within(c).findByRole<HTMLInputElement>("combobox", { name: kw });
/** [name, WHERE, ORDER BY] */
type FilterCase = readonly [string, string, string];
const filterStory = (theme: "dark" | "light", [name, where, orderBy]: FilterCase, play?: S["play"]): S => ({
  name: `Table data — colors: ${name} (${theme})`,
  globals: { theme },
  render: () => <ColoredFilter where={where} orderBy={orderBy} />,
  play,
});
const inList: FilterCase = ["IN with numbers", "id IN (366, 3934)", ""];
const strings: FilterCase = ["strings and a comment", "user_name = 'paid' AND user_name LIKE '%@example.com' -- note", ""];
const isNotNull: FilterCase = ["IS NOT NULL", "user_name IS NOT NULL AND id > 100", ""];
const functions: FilterCase = ["functions", "lower(user_name) = 'a@b.com' AND id BETWEEN 1 AND 10", "coalesce(user_name, 'x')"];
const orderBy: FilterCase = ["ORDER BY … DESC NULLS LAST", "", "user_name DESC NULLS LAST, id"];
const completion: FilterCase = ["completion list open", "", ""];
const typeInWhere: S["play"] = async ({ canvasElement }) => userEvent.type(await filterField(canvasElement, "WHERE"), "id IN (1) AND u");
const caretText: FilterCase = ["caret mid-text, a selection", "id IN (366, 3934) AND user_name = 'paid'", "id DESC"];
const caretMid: S["play"] = async ({ canvasElement }) => {
  const w = await filterField(canvasElement, "WHERE");
  w.focus();
  w.setSelectionRange(3, 5);
};
export const FilterColorsInDark = filterStory("dark", inList);
export const FilterColorsInLight = filterStory("light", inList);
export const FilterColorsStringsDark = filterStory("dark", strings);
export const FilterColorsStringsLight = filterStory("light", strings);
export const FilterColorsIsNotNullDark = filterStory("dark", isNotNull);
export const FilterColorsIsNotNullLight = filterStory("light", isNotNull);
export const FilterColorsFunctionsDark = filterStory("dark", functions);
export const FilterColorsFunctionsLight = filterStory("light", functions);
export const FilterColorsOrderByDark = filterStory("dark", orderBy);
export const FilterColorsOrderByLight = filterStory("light", orderBy);
export const FilterColorsCompletionDark = filterStory("dark", completion, typeInWhere);
export const FilterColorsCompletionLight = filterStory("light", completion, typeInWhere);
export const FilterColorsCaretDark = filterStory("dark", caretText, caretMid);
export const FilterColorsCaretLight = filterStory("light", caretText, caretMid);

export const Chart: S = { name: "Result Chart", render: () => <Frame><ResultChart result={sales} /></Frame> };
export const Grid: S = {
  name: "Result Grid",
  render: () => (
    <Frame>
      <ResultGrid result={sales} running={false} loadingMore={false} query="select region, month, orders, revenue from sales" onFetchMore={noop} onSubmit={async () => {}} onReload={noop} onCancel={noop} onExport={noop} />
    </Frame>
  ),
};

/** Column widths (#109): drag a header's right edge, double-click it to fit, right-click a header for Fit Column / Fit All Columns /
 * Reset Widths, ⌃⌥← / ⌃⌥→ on the current column. memo is longer than its computed width (cut with …); Fit on receiver_name counts
 * each Hangul character as 2, as the TUI draws it, so the whole name shows */
const orders: QueryResult = {
  columns: [
    { name: "idx", typeName: "INT8" },
    { name: "order_no", typeName: "VARCHAR" },
    { name: "receiver_name", typeName: "VARCHAR" },
    { name: "memo", typeName: "TEXT" },
    { name: "created_at", typeName: "TIMESTAMPTZ" },
  ],
  rows: [
    [486, "O-20261101", "김민지", "first order after the promotion; the customer asked for a call before delivery, then changed the address twice and asked for gift wrap", "2026-11-01 10:10:00 +09:00"],
    [487, "O-20261102", "이수진", null, "2026-11-02 10:11:00 +09:00"],
    [488, "O-20261103", "박민수 (배송 전 전화 요청, 경비실 보관)", "refund requested", "2026-11-03 10:12:00 +09:00"],
    [489, "O-20261104", "최지우", "gift wrap", "2026-11-04 10:13:00 +09:00"],
  ],
  rowsAffected: 0,
  truncated: false,
  elapsedMs: 3,
  hasResultSet: true,
};
export const GridColumnWidths: S = {
  name: "Result Grid — column widths (try it)",
  render: () => (
    <div style={{ position: "relative", height: 220, border: "1px solid var(--ui-border)" }}>
      <ResultGrid result={orders} widthsOf="story-orders" running={false} loadingMore={false} query="select * from orders" onFetchMore={noop} onSubmit={async () => {}} onReload={noop} onCancel={noop} onExport={noop} />
    </div>
  ),
};

/** Every value class with NULLs, in a panel two rows high: the header stays under the toolbar while scrolling (#82), NULL sits on the right (#75) */
const mixed: QueryResult = {
  columns: [
    { name: "card_brand", typeName: "TEXT" },
    { name: "amount", typeName: "NUMERIC" },
    { name: "refunded", typeName: "BOOL" },
    { name: "paid_at", typeName: "TIMESTAMPTZ" },
    { name: "meta", typeName: "JSONB" },
    { name: "receipt", typeName: "BYTEA" },
    ...Array.from({ length: 8 }, (_, i) => ({ name: `extra_${i + 1}`, typeName: "INT4" })),
  ],
  rows: Array.from({ length: 40 }, (_, i) => [
    i % 4 === 3 ? null : ["VISA", "MASTER", "AMEX"][i % 3],
    i % 3 === 1 ? null : (129000 * (i + 1)).toFixed(2),
    i % 5 === 4 ? null : i % 2 === 0,
    i % 6 === 5 ? null : `2026-10-28 09:${String(i).padStart(2, "0")}:00 +09:00`,
    i % 2 ? null : `{"pg":"toss","n":${i}}`,
    i % 3 ? null : "0xDEADBEEF",
    ...Array.from({ length: 8 }, (_, j) => ((i + j) % 4 === 0 ? null : i * 10 + j)),
  ]),
  rowsAffected: 0,
  truncated: false,
  elapsedMs: 4,
  hasResultSet: true,
};
export const GridShort: S = {
  name: "Result Grid — short panel, every value class",
  render: () => (
    <div style={{ position: "relative", height: 140, border: "1px solid var(--ui-border)" }}>
      <ResultGrid result={mixed} running={false} loadingMore={false} query="select * from payment_check" onFetchMore={noop} onSubmit={async () => {}} onReload={noop} onCancel={noop} onExport={noop} />
    </div>
  ),
};

/** Loading more rows (infinite scroll, #94): nothing on the grid (no row is covered); the toolbar's ↻ is ■ (cancels the fetch, the rows stay),
 * the status bar shows it as it shows a run (✕ on hover cancels too) */
export const GridLoadingMore: S = {
  name: "Result Grid — loading more rows",
  render: () => (
    <div style={{ display: "flex", flexDirection: "column", height: 284, border: "1px solid var(--ui-border)" }}>
      <div style={{ position: "relative", flex: 1 }}>
        <ResultGrid result={{ ...mixed, truncated: true }} running={false} loadingMore query="select * from payment_check" onFetchMore={noop} onSubmit={async () => {}} onReload={noop} onCancel={noop} onExport={noop} />
      </div>
      <StatusBar status="" busy={{ label: "Loading more rows", since: Date.now() - 1200, onCancel: noop }} readOnly={false} onUpdate={noop} jobs={[]} widgets={{ grid: CELL_3_5 }} />
    </div>
  ),
};
/** Count all rows (#233): the row count's + is a button (DataGrip's Count rows): a table tab counts its table with its filter, a
 * console result its statement. While it counts, the toolbar says so with ■ and the status bar shows it as a run (time, ✕, ⌘F2);
 * the total then stays next to the loaded rows until the result runs again */
const rowCountGrid = (count?: QueryResult["count"]) => (
  <div style={{ position: "relative", height: 150, border: "1px solid var(--ui-border)" }}>
    <ResultGrid result={{ ...mixed, truncated: true, count }} running={false} loadingMore={false} query="select * from payment_check" onFetchMore={noop} onCountRows={noop} onStopCount={noop} onSubmit={async () => {}} onReload={noop} onCancel={noop} onExport={noop} />
  </div>
);
export const GridRowCount: S = {
  name: "Result Grid — count rows (+ · counting · counted)",
  render: () => (
    <div style={{ display: "flex", flexDirection: "column", gap: 6, padding: 12 }}>
      <Text size="sm" tone="muted">More rows to load: the + counts them</Text>
      {rowCountGrid()}
      <Text size="sm" tone="muted">Counting: ■ stops it; the status bar shows it as a run</Text>
      {rowCountGrid({ since: Date.now() })}
      <StatusBar status="" busy={{ label: "Counting rows", since: Date.now() - 3400, onCancel: noop }} readOnly={false} onUpdate={noop} jobs={[]} />
      <Text size="sm" tone="muted">Counted</Text>
      {rowCountGrid({ total: 1234567 })}
    </div>
  ),
};
export const GridRowCountLight: S = { ...GridRowCount, name: "Result Grid — count rows (light)", globals: { theme: "light" } };

/** A load-more that failed (#80, #157: after a reconnect the core asks to run it again): the whole reason below the rows (covering
 * none) with Run again, which runs the statement again and gives the keys back to the grid */
export const GridLoadMoreFailed: S = {
  name: "Result Grid — load more failed",
  render: () => (
    <div style={{ position: "relative", height: 300, width: 640, border: "1px solid var(--ui-border)" }}>
      <ResultGrid
        result={{
          ...mixed,
          truncated: true,
          moreError:
            "Couldn't load more rows: the data source reconnected and the old session had a setting (it ran SET). Run the query again to load more rows. A new connection doesn't have it. A data source reconnects when its settings are saved, it is disconnected or dropped for being idle, or its connection is lost; the result's session ended with the old connection.",
        }}
        running={false}
        loadingMore={false}
        query="select * from payment_check"
        onFetchMore={noop}
        onSubmit={async () => {}}
        onReload={noop}
        onCancel={noop}
        onExport={noop}
      />
    </div>
  ),
};

/** A result that can't load more any more (#239): a later statement of its run ended its cursor and the core can't read it again
 * (here: read in a transaction that had changed something), or it was read whole (RETURNING, SHOW, a Redis reply). It says why at
 * once, as a failed load-more does; its + stays but isn't the Count Rows button (the same reason holds for counting) */
const cantLoadMore = (moreError: string) => (
  <div style={{ position: "relative", height: 260, width: 640, border: "1px solid var(--ui-border)" }}>
    <ResultGrid result={{ ...mixed, truncated: true, moreError }} running={false} loadingMore={false} query="select * from payment_check" onFetchMore={noop} onSubmit={async () => {}} onReload={noop} onCancel={noop} onExport={noop} />
  </div>
);
export const GridCantLoadMore: S = {
  name: "Result Grid — can't load more (earlier result · read whole)",
  render: () => (
    <div style={{ display: "flex", flexDirection: "column", gap: 6, padding: 12 }}>
      <Text size="sm" tone="muted">An earlier result of `BEGIN; UPDATE …; SELECT …; COMMIT`: the COMMIT ended its cursor</Text>
      {cantLoadMore("Couldn't load more rows: it was read in a transaction that changed data. Run it again on its own to load more rows. Its cursor ended when the next statement ran (COMMIT). Another connection doesn't see that transaction's changes.")}
      <Text size="sm" tone="muted">An `INSERT … RETURNING` cut at the page size</Text>
      {cantLoadMore("Couldn't load more rows: only a query's rows (SELECT, WITH, VALUES, TABLE) load in pages. Select the rest with a query. This statement would have to run again.")}
    </div>
  ),
};
export const GridCantLoadMoreLight: S = { ...GridCantLoadMore, name: "Result Grid — can't load more (light)", globals: { theme: "light" } };

/** Value Editor panel (⇧↩): beside the grid, not over it; follows the current cell (↑↓ keep moving the grid), jsonb pretty-printed and highlighted */
export const GridValuePanel: S = {
  name: "Result Grid — Value Editor panel (⇧↩)",
  render: () => (
    <div style={{ position: "relative", height: 420, border: "1px solid var(--ui-border)" }}>
      <ResultGrid result={mixed} edit={{ schema: "public", table: "payment_check", pk: ["card_brand"] }} running={false} loadingMore={false} query="select * from payment_check" onFetchMore={noop} onSubmit={async () => {}} onReload={noop} onCancel={noop} onExport={noop} />
    </div>
  ),
  play: async ({ canvasElement }) => {
    await userEvent.click(within(canvasElement).getAllByRole("gridcell", { name: '{"pg":"toss","n":0}' })[0]);
    await userEvent.keyboard("{Shift>}{Enter}{/Shift}");
  },
};

/** Selection as a list of ranges (DataGrip): a 3×2 range, then ⌘-click row 5 and one cell of row 8; copy and the edits take every range */
export const GridMultiSelect: S = {
  name: "Result Grid — multi-range selection (⌘-click)",
  render: () => (
    <div style={{ position: "relative", height: 320, border: "1px solid var(--ui-border)" }}>
      <ResultGrid result={mixed} edit={{ schema: "public", table: "payment_check", pk: ["card_brand"] }} running={false} loadingMore={false} query="select * from payment_check" onFetchMore={noop} onSubmit={async () => {}} onReload={noop} onCancel={noop} onExport={noop} />
    </div>
  ),
  play: async ({ canvasElement }) => {
    const c = within(canvasElement);
    // One user session, so the held ⇧ / ⌘ reach the clicks
    const user = userEvent.setup();
    await user.click(c.getAllByRole("gridcell", { name: "VISA" })[0]);
    await user.keyboard("{Shift>}");
    await user.click(c.getByRole("gridcell", { name: "387000.00" }));
    await user.keyboard("{/Shift}{Meta>}");
    await user.click(c.getByRole("rowheader", { name: "5" }));
    await user.click(c.getByRole("gridcell", { name: "2026-10-28 09:07:00 +09:00" }));
    await user.keyboard("{/Meta}");
  },
};

/** Submit Changes (⌘↩ › Preview): the statements in the console's colors, in the data source's dialect */
export const GridSubmitChanges: S = {
  name: "Result Grid — Submit Changes",
  render: () => (
    <div style={{ position: "relative", height: 320, border: "1px solid var(--ui-border)" }}>
      <ResultGrid result={mixed} edit={{ schema: "public", table: "payment_check", pk: ["card_brand"] }} running={false} loadingMore={false} query="select * from payment_check" onFetchMore={noop} onSubmit={async () => {}} onReload={noop} onCancel={noop} onExport={noop} />
    </div>
  ),
  play: async ({ canvasElement }) => {
    const c = within(canvasElement);
    await userEvent.click(c.getAllByRole("gridcell", { name: "VISA" })[0]);
    await userEvent.click(c.getByRole("button", { name: /^Add Row/ }));
    await userEvent.click(c.getAllByRole("gridcell", { name: "MASTER" })[0]);
    await userEvent.click(c.getByRole("button", { name: /^Delete Row/ }));
    await userEvent.click(c.getByRole("button", { name: /^Preview Pending Changes/ }));
    await waitFor(() => expect(canvasElement.ownerDocument.querySelector(".sql-preview .ui-hl-keyword")).not.toBeNull());
  },
};

/** Submit Changes after a new row's key came out of a sequence behind the table (#167): the server's error, then what happened and
 *  the SQL that fixes it, to copy (Qurry doesn't run it) */
export const GridSubmitSequenceBehind: S = {
  name: "Result Grid — Submit Changes, key sequence behind",
  render: () => (
    <div style={{ position: "relative", height: 420, border: "1px solid var(--ui-border)" }}>
      <ResultGrid
        result={consoleUsers}
        edit={{ schema: "public", table: "users", pk: ["id"] }}
        target="dev"
        running={false}
        loadingMore={false}
        query="select * from users"
        onFetchMore={noop}
        onSubmit={(sql) => Promise.reject(`error returned from database: duplicate key value violates unique constraint "users_pkey"\nKey (id)=(1) already exists.\n→ ${sql[sql.length - 1]}`)}
        onReload={noop}
        onCancel={noop}
        onExport={noop}
      />
    </div>
  ),
  play: async ({ canvasElement }) => {
    const c = within(canvasElement);
    await userEvent.click(c.getAllByRole("gridcell", { name: "kim" })[0]);
    await userEvent.click(c.getByRole("button", { name: /^Add Row/ }));
    await userEvent.click(c.getByRole("button", { name: /^Submit/ }));
    await waitFor(() => expect(canvasElement.ownerDocument.querySelector(".ui-fix-sql code")?.textContent).toBe("SELECT setval(pg_get_serial_sequence('public.users', 'id'), (SELECT max(id) FROM public.users));"));
  },
};

/** Generated or saved SQL (Submit Changes, DDL and migrate previews, history, Production log): the console's colors per dialect */
const SAMPLE_SQL = `-- refund the duplicated payments
UPDATE public.payments SET status = 'refunded', meta = E'{"pg":"toss","n":1}', updated_at = now() WHERE id IN (1042, 1043);
INSERT INTO public.audit (actor, note) VALUES ('ops', NULL);
SELECT count(*), max(amount) FROM public.payments WHERE paid_at >= DATE '2026-10-01';`;
const SqlBlockDemo = () => (
  <div style={{ display: "grid", gap: 12, width: 640 }}>
    <SqlBlock sql={SAMPLE_SQL} kind="postgres" />
    <SqlBlock sql={"# MySQL: # is a comment, \"…\" a string\nUPDATE shop.users SET note = \"vip\" WHERE id = 7;"} kind="mysql" />
  </div>
);
export const SqlBlockDark: S = { name: "SQL block — dark", globals: { theme: "dark" }, render: () => <SqlBlockDemo /> };
export const SqlBlockLight: S = { name: "SQL block — light", globals: { theme: "light" }, render: () => <SqlBlockDemo /> };
/** Thousands of statements: colored up to SqlBlock's limit, the rest plain, so the preview opens at once */
export const SqlBlockLarge: S = {
  name: "SQL block — 5,000 INSERTs",
  render: () => {
    const json = JSON.stringify({ items: Array.from({ length: 12 }, (_, i) => ({ sku: `SKU-${i}`, qty: i, note: "long text ".repeat(4) })) });
    const sql = Array.from({ length: 5000 }, (_, i) => `INSERT INTO public.events (id, kind, payload) VALUES (${i}, 'order', '${json}');`).join("\n");
    return <SqlBlock className="sql-preview" sql={sql} kind="postgres" />;
  },
};

export const History: S = { name: "Query History", render: () => <HistoryDialog connId="dev" kind="postgres" title="[DEV] shop_app Query History" onPick={noop} onClose={noop} /> };
/** Search Everywhere with its scope picker: this workspace has [DEV] shop_app and [MySQL] shop; All Places adds the others */
const MYSQL = conn("my", "[MySQL] shop", "mysql", "#22524f", { database: "shop" });
function SearchDemo({ initialTab, initial }: { initialTab: SeTab; initial: SearchScope }) {
  const [scope, setScope] = useState<SearchScope>(initial);
  return (
    <div style={{ height: 520, position: "relative" }}>
      <SearchEverywhere
        initialTab={initialTab}
        conns={[...CONNS, MYSQL]}
        contextConnId="dev"
        wsConnIds={["dev", "my"]}
        scope={scope}
        onScopeChange={setScope}
        files={[{ key: "f1", icon: <ConsoleIcon />, title: "console [DEV] shop_app", hint: "[DEV] shop_app", open: true }]}
        actions={[{ name: "Production Log…", group: "Run", run: noop }, { name: "Generate Test Data…", group: "Data", run: noop }]}
        onClose={noop}
        onSelectInTree={noop}
        onOpenData={noop}
        onDdl={noop}
        onQuickDoc={noop}
        onOpenFile={noop}
      />
    </div>
  );
}
/** Search Everywhere (⇧⇧): drag its header (the tabs row, not the tabs, scope or search field) to move it, as a dialog */
export const Search: S = { name: "Search Everywhere (⇧⇧)", render: () => <SearchDemo initialTab="all" initial="workspace" /> };
/** Go to Database Object (⌘o) in This Workspace: PostgreSQL and MySQL objects of the workspace's two sources; the ⓘ says what each scope covers */
export const SearchScopePicker: S = {
  name: "Search Everywhere — scope picker",
  render: () => <SearchDemo initialTab="database" initial="workspace" />,
  play: async ({ canvasElement }) => {
    const c = within(canvasElement);
    await waitFor(() => expect(c.getByText("product_reviews")).toBeTruthy());
    await expect(c.getByRole("combobox", { name: "Search scope" })).toHaveValue("workspace");
    await userEvent.click(c.getByRole("button", { name: "About Search scope" }));
  },
};
export const SearchAllPlaces: S = { name: "Search Everywhere — All Places", render: () => <SearchDemo initialTab="database" initial="all" /> };
export const FindInData: S = { name: "Full-text Search", render: () => <FullTextSearchDialog scope={{ connId: "dev", connName: "[DEV] shop_app", db: "shop_app", schemas: ["public"], tables: [] }} onClose={noop} onSearch={noop} /> };
/** Find tool window (⇧⌘F) after a search in which one table timed out and one failed (#272): the line under the summary says
 * so, and opens into the tables with their reasons; the matches of the other tables still show */
const FIND_RUN: FindRun = {
  id: "r1",
  title: '"kim"',
  scope: { connId: "dev", connName: "[DEV] shop_app", db: "shop_app", schemas: ["public"], tables: [] },
  running: false,
  text: "kim",
  matchCase: false,
  hits: [{ schema: "public", table: "users", whereClause: "", result: { columns: [{ name: "id", typeName: "int8" }, { name: "user_name", typeName: "text" }, { name: "email", typeName: "text" }], rows: [[1, "kim", "kim@example.com"], [7, "kimberly", "kimberly@example.com"]], rowsAffected: 0, truncated: false, elapsedMs: 4, hasResultSet: true } }],
  timedOut: ["public.payments"],
  failed: [["public.audit_log", "[42501] ERROR: permission denied for table audit_log"]],
};
export const FindNotSearched: S = {
  name: "Full-text Search — tables not searched",
  render: () => (
    <div style={{ height: 320 }}>
      <FindPanel runs={[FIND_RUN]} active="r1" onActive={noop} onClose={noop} onCloseRun={noop} onPin={noop} onOpen={noop} />
    </div>
  ),
  play: async ({ canvasElement }) => {
    const c = within(canvasElement);
    await userEvent.click(c.getByRole("button", { name: /2 tables not searched/ }));
    await expect(c.getByText("public.payments")).toBeTruthy();
    await expect(c.getByText("public.audit_log")).toBeTruthy();
  },
};
/** Switcher (⌃⇥): drag its title to move it, as a dialog */
export const SwitcherStory: S = {
  name: "Switcher (⌃⇥)",
  render: () => (
    <Switcher
      items={[
        { key: "a", icon: <ConsoleIcon />, title: "console [DEV] shop_app", hint: "[DEV] shop_app", open: true, color: "#5f5b24" },
        { key: "b", icon: <TableIcon />, title: "users", hint: "[PROD] shop_app · public", open: true, color: "#6e2a2a" },
        { key: "d", icon: <TabIcon kind="ddl" obj="view" />, title: "active_users [DDL]", hint: "[PROD] shop_app", open: true, color: "#6e2a2a" },
        { key: "c", icon: <ReportIcon />, title: "Sessions & Locks", hint: "[PROD] shop_app", open: true },
      ]}
      start={1}
      onPick={noop}
      onClose={noop}
    />
  ),
};
export const Keymap: S = { name: "Keymap Reference (⇧⌘/)", render: () => <KeymapDialog onClose={noop} onEdit={noop} /> };

export const Export: S = { name: "Export Data", render: () => <ExportDialog req={{ target: "dev", sql: "select * from public.users", name: "users", table: ["public", "users"] }} onExport={noop} onClose={noop} /> };
export const Import: S = { name: "Import Data", render: () => <ImportDialog target="dev" schema="public" table="users" onImport={noop} onClose={noop} /> };
export const Backup: S = { name: "Back Up Database", render: () => <BackupDialog what="shop_app" pg onRun={noop} onClose={noop} /> };
export const BackupMysql: S = { name: "Back Up Database (MySQL)", render: () => <BackupDialog what="shop_app" pg={false} onRun={noop} onClose={noop} /> };
export const Update: S = {
  name: "Update available",
  render: () => (
    <UpdateDialog
      info={{ current: "0.2.5", latest: { version: "0.2.6", url: "https://github.com/Hkhyyy/qurry/releases/tag/v0.2.6", notes: "", assets: [] }, changes: [{ version: "0.2.6", changes: ["[feat] Data tools · result charts · Production safety", "[fix] Explorer horizontal scroll"] }] } as never}
      onClose={noop}
    />
  ),
};

/** DDL tab → Structure (the toolbar's SQL | Structure switch picks it). Read-only sections from the table's metadata */
export const DdlStructure: S = { name: "DDL — Structure", render: () => <Frame h={720}><TableStructureView target="dev" schema="public" table="users" visible onShowSql={noop} /></Frame> };
export const DdlStructureBasics: S = {
  name: "DDL — Structure (source reports only the basics)",
  render: () => <Frame h={720}><TableStructureView target="dev" schema="billing" table="invoices" visible onShowSql={noop} /></Frame>,
};
export const DdlStructureError: S = {
  name: "DDL — Structure (load failed)",
  beforeEach: () => {
    (globalThis as any).__mockStructureFail = "connection reset by peer";
    return () => delete (globalThis as any).__mockStructureFail;
  },
  render: () => <Frame h={240}><TableStructureView target="dev" schema="public" table="users" visible onShowSql={noop} /></Frame>,
};
export const Diagram: S = { name: "Diagram (ERD)", render: () => <Frame h={600}><ErdView target="dev" schemas={["public"]} visible onOpenTable={noop} onStatus={noop} /></Frame> };
/** The toolbar's database picker: [PROD] shop_app's shown databases, preselected on its default */
const dbaDb = { database: "shop_app", loadDbs: async () => ["postgres", "shop_app", "shop_app_test"], fixedDb: false, onDatabase: noop };
/** Picking a database reruns the report there (the mock's Table Sizes names the database it ran on) */
function DbaPicker() {
  const [db, setDb] = useState("shop_app");
  return (
    <DbaReport target={db === "shop_app" ? "prod" : `prod::${db}`} connName="[PROD] shop_app" report="table_sizes" readOnly={false} dialect={dialectOf("postgres")} visible {...dbaDb} database={db} onDatabase={setDb} onReport={noop} onOpenConsole={noop} onStatus={noop} />
  );
}
export const Dba: S = {
  name: "Database Admin",
  render: () => (
    <Frame h={600}>
      <DbaReport target="prod" connName="[PROD] shop_app" report="sessions" readOnly={false} dialect={dialectOf("postgres")} visible {...dbaDb} onReport={noop} onOpenConsole={noop} onStatus={noop} />
    </Frame>
  ),
};
export const DbaSlowQueries: S = {
  name: "Database Admin: Slow Queries",
  render: () => (
    <Frame h={600}>
      <DbaReport target="prod" connName="[PROD] shop_app" report="slow_queries" readOnly={false} dialect={dialectOf("postgres")} visible {...dbaDb} onReport={noop} onOpenConsole={noop} onStatus={noop} />
    </Frame>
  ),
};
export const DbaUnusedIndexes: S = {
  name: "Database Admin: Unused Indexes",
  render: () => (
    <Frame h={600}>
      <DbaReport target="prod" connName="[PROD] shop_app" report="unused_indexes" readOnly={false} dialect={dialectOf("postgres")} visible {...dbaDb} onReport={noop} onOpenConsole={noop} onStatus={noop} />
    </Frame>
  ),
};
export const DbaDatabase: S = {
  name: "Database Admin: database picker",
  render: () => (
    <Frame h={600}>
      <div style={{ display: "grid", gridTemplateRows: "1fr 1fr 1fr 1fr", height: "100%" }}>
        <DbaPicker />
        {/* MySQL without a default schema: all schemas, or one picked */}
        <DbaReport target="my" connName="[MySQL] shop" report="slow_queries" readOnly={false} dialect={dialectOf("mysql")} visible database="" loadDbs={async () => ["", "shop", "shop_archive"]} fixedDb={false} onDatabase={noop} onReport={noop} onOpenConsole={noop} onStatus={noop} />
        {/* The account can't connect to the default database, so the list can't be read: open the picker for the way out */}
        <DbaReport target="prod" connName="[PROD] shop_app" report="sessions" readOnly={false} dialect={dialectOf("postgres")} visible database="shop_app" loadDbs={() => Promise.reject('permission denied for database "shop_app"')} fixedDb={false} onDatabase={noop} onReport={noop} onOpenConsole={noop} onStatus={noop} />
        {/* One fixed database: shown, read-only */}
        <DbaReport target="prod" connName="[PROD] shop_app" report="sessions" readOnly={false} dialect={dialectOf("postgres")} visible database="shop_app" loadDbs={async () => []} fixedDb onDatabase={noop} onReport={noop} onOpenConsole={noop} onStatus={noop} />
      </div>
    </Frame>
  ),
};
export const DbaError: S = {
  name: "Database Admin: report error",
  render: () => (
    <Frame h={600}>
      <div style={{ display: "grid", gridTemplateRows: "1fr 1fr", height: "100%" }}>
        <DbaReport target="busy" connName="[PROD] shop_app" report="sessions" readOnly={false} dialect={dialectOf("postgres")} visible {...dbaDb} onReport={noop} onOpenConsole={noop} onStatus={noop} />
        <DbaReport target="maria" connName="[MariaDB] shop" report="slow_queries" readOnly={false} dialect={dialectOf("mysql")} visible {...dbaDb} onReport={noop} onOpenConsole={noop} onStatus={noop} />
      </div>
    </Frame>
  ),
};
export const DbaStale: S = {
  name: "Database Admin: refresh failed",
  render: () => (
    <Frame h={600}>
      <DbaReport target="flaky" connName="[PROD] shop_app" report="sessions" readOnly={false} dialect={dialectOf("postgres")} visible {...dbaDb} onReport={noop} onOpenConsole={noop} onStatus={noop} />
    </Frame>
  ),
};
export const Migrate: S = { name: "Compare & Migrate", render: () => <Frame h={600}><MigrateView conns={CONNS} initialConnId="dev" onOpenConsole={noop} onStatus={noop} /></Frame> };
export const Rag: S = { name: "AI Search (RAG)", render: () => <Frame h={600}><RagView conns={CONNS} runJob={async (_l, run) => run("job")} onStatus={noop} /></Frame> };
/** ⌘↩ at startup while the WebAssembly module loads: shown like a run in the status bar; the toolbar's ■, the ✕ on hover or ⌘F2 drops it */
export const ConsoleSplitterLoading: S = {
  name: "Console — loading the statement splitter",
  render: () => (
    <div style={{ width: 760, border: "1px solid var(--ui-border)" }}>
      <StatusBar status="" busy={{ label: "Loading the statement splitter", since: Date.now(), onCancel: noop }} readOnly={false} onUpdate={noop} jobs={[]} />
    </div>
  ),
};
/** The module failed to load: the run didn't start and Output says what to do (status bar: "Not run: …") */
export const ConsoleSplitterFailed: S = {
  name: "Console — statement splitter couldn't load",
  render: () => (
    <Frame h={420}>
      <ConsolePane
        tabId="story" target="dev" initialSql={"select * from customers;\nselect 1;"} connName="[DEV] shop_app" kind="postgres" dialect={dialectOf("postgres")} database="shop_app" schema="public"
        dbList={[]} schemaList={[]} running={false} loadingMore={false} results={[]} activeResult="output"
        output={[{ ts: "10:24:01", text: SPLITTER_FAILED, level: "error" }]} txManual={false} inTx={false}
        onChange={noop} onExecute={noop} onCancel={noop} onSetActiveResult={noop} onCaret={noop} onStatements={noop} onPin={noop} onCloseResult={noop} onFetchMore={noop} onSubmit={async () => {}} onExport={noop} onHistory={noop}
        onTxMode={noop} onCommit={noop} onRollback={noop} onLoadDbs={noop} onLoadSchemas={noop} onSwitchDb={noop} onSwitchSchema={noop} registerApi={noop} onClearOutput={noop} onError={noop} onLoadingChange={noop}
      />
    </Frame>
  ),
};
/** ⌘↩ inside one of several statements: the Statements popup has the keys; the editor highlights what the highlighted option runs */
export const ConsoleStatementsPopup: S = {
  name: "Console — Statements popup (⌘↩)",
  render: () => (
    <Frame h={420}>
      <ConsolePane
        tabId="story-stmts" target="dev" initialSql={"select * from customers;\nselect 1;\nselect 2;"} connName="[DEV] shop_app" kind="postgres" dialect={dialectOf("postgres")} database="shop_app" schema="public"
        dbList={[]} schemaList={[]} running={false} loadingMore={false} results={[]} activeResult="output"
        output={[]} txManual={false} inTx={false}
        onChange={noop} onExecute={noop} onCancel={noop} onSetActiveResult={noop} onCaret={noop} onStatements={noop} onPin={noop} onCloseResult={noop} onFetchMore={noop} onSubmit={async () => {}} onExport={noop} onHistory={noop}
        onTxMode={noop} onCommit={noop} onRollback={noop} onLoadDbs={noop} onLoadSchemas={noop} onSwitchDb={noop} onSwitchSchema={noop} registerApi={noop} onClearOutput={noop} onError={noop} onLoadingChange={noop}
      />
    </Frame>
  ),
  play: async ({ canvasElement }) => {
    // ⌘↩ through the editor's own action (synthetic key events don't reach Monaco's keybindings)
    const ed = await waitFor(() => monaco.editor.getEditors().find((e) => canvasElement.contains(e.getContainerDomNode())) ?? Promise.reject(new Error("no editor yet")));
    ed.focus();
    ed.trigger("story", "dbtool.run", null);
    const chooser = await waitFor(() => canvasElement.querySelector<HTMLElement>(".stmt-chooser") ?? Promise.reject(new Error("no popup yet")), { timeout: 10000 });
    fireEvent.keyDown(chooser, { key: "ArrowDown" });
    await waitFor(() => expect(canvasElement.querySelector(".stmt-preview")).not.toBeNull(), { timeout: 10000 });
  },
};
/** The editor's context menu: Save as Snippet… keeps the selection, or the statement at the caret, as written (its :name left in, #288) */
export const ConsoleContextMenu: S = {
  name: "Console — context menu (Save as Snippet…)",
  render: () => (
    <Frame h={420}>
      <ConsolePane {...consoleProps} tabId="story-ctx" initialSql={"select 1;\nselect * from orders where id = :id;"} results={[]} activeResult="output" onSaveSnippet={noop} />
    </Frame>
  ),
  play: async ({ canvasElement }) => {
    const ed = await waitFor(() => monaco.editor.getEditors().find((e) => canvasElement.contains(e.getContainerDomNode())) ?? Promise.reject(new Error("no editor yet")));
    ed.focus();
    ed.setPosition({ lineNumber: 2, column: 10 });
    // A right-click on the second line (Monaco opens its menu at the pointer)
    const line = canvasElement.querySelectorAll<HTMLElement>(".view-line")[1];
    const r = line.getBoundingClientRect();
    fireEvent.contextMenu(line, { clientX: r.left + 40, clientY: r.top + r.height / 2, button: 2 });
    await waitFor(() => expect(document.querySelector(".monaco-menu-container")?.textContent).toContain("Save as Snippet…"), { timeout: 10000 });
  },
};
/** The shared completion engine in the console (mock metadata: orders.user_id → users.id, the user function order_total): an
 * unknown column underlined (⌥↩ lists the closest names) and signature help inside a call's parentheses */
export const ConsoleAssist: S = {
  name: "Console — unknown name and signature help",
  render: () => (
    <Frame h={420}>
      <ConsolePane
        tabId="story-assist" target="dev" initialSql={"select nme, order_total(id, ) from orders o\njoin users u on o.user_id = u.id;"} connName="[DEV] shop_app" kind="postgres" dialect={dialectOf("postgres")} database="shop_app" schema="public"
        dbList={[]} schemaList={[]} running={false} loadingMore={false} results={[]} activeResult="output"
        output={[]} txManual={false} inTx={false}
        onChange={noop} onExecute={noop} onCancel={noop} onSetActiveResult={noop} onCaret={noop} onStatements={noop} onPin={noop} onCloseResult={noop} onFetchMore={noop} onSubmit={async () => {}} onExport={noop} onHistory={noop}
        onTxMode={noop} onCommit={noop} onRollback={noop} onLoadDbs={noop} onLoadSchemas={noop} onSwitchDb={noop} onSwitchSchema={noop} registerApi={noop} onClearOutput={noop} onError={noop} onLoadingChange={noop}
      />
    </Frame>
  ),
  play: async ({ canvasElement }) => {
    const ed = await waitFor(() => monaco.editor.getEditors().find((e) => canvasElement.contains(e.getContainerDomNode())) ?? Promise.reject(new Error("no editor yet")));
    await waitFor(() => expect(canvasElement.querySelector(".squiggly-warning")).not.toBeNull(), { timeout: 10000 });
    ed.focus();
    // Inside order_total( id, ‸): its second parameter
    ed.setPosition({ lineNumber: 1, column: "select nme, order_total(id, ".length + 1 });
    ed.trigger("story", "editor.action.triggerParameterHints", null);
    await waitFor(() => expect(document.querySelector(".parameter-hints-widget .parameter.active")?.textContent).toBe("with_tax boolean"), { timeout: 10000 });
  },
};
/** A bracket left open: an error marker from it to the end of its line (hover: "Unclosed '('"), as the TUI underlines it */
export const ConsoleUnclosedBracket: S = {
  name: "Console — unclosed bracket",
  render: () => (
    <Frame h={420}>
      <ConsolePane
        tabId="story-unclosed" target="dev" initialSql={"select user_id, count(*\n  from payment\n where card_brand in ('VISA', 'MASTER')\n group by 1;"} connName="[DEV] shop_app" kind="postgres" dialect={dialectOf("postgres")} database="shop_app" schema="public"
        dbList={[]} schemaList={[]} running={false} loadingMore={false} results={[]} activeResult="output"
        output={[]} txManual={false} inTx={false}
        onChange={noop} onExecute={noop} onCancel={noop} onSetActiveResult={noop} onCaret={noop} onStatements={noop} onPin={noop} onCloseResult={noop} onFetchMore={noop} onSubmit={async () => {}} onExport={noop} onHistory={noop}
        onTxMode={noop} onCommit={noop} onRollback={noop} onLoadDbs={noop} onLoadSchemas={noop} onSwitchDb={noop} onSwitchSchema={noop} registerApi={noop} onClearOutput={noop} onError={noop} onLoadingChange={noop}
      />
    </Frame>
  ),
  play: async ({ canvasElement }) => {
    await waitFor(() => expect(canvasElement.querySelector(".squiggly-error")).not.toBeNull(), { timeout: 10000 });
  },
};
/** The story's console editor (Monaco), once it is there */
const storyEditor = (canvasElement: HTMLElement) => waitFor(() => monaco.editor.getEditors().find((e) => canvasElement.contains(e.getContainerDomNode())) ?? Promise.reject(new Error("no editor yet")));
/** ⌘↩ inside a subquery (DataGrip): the popup offers it after the whole statement, innermost first; the editor highlights exactly it */
export const ConsoleRunSubquery: S = {
  name: "Console — run a subquery (⌘↩)",
  render: () => (
    <Frame h={420}>
      <ConsolePane {...consoleProps} tabId="story-subquery" results={[]} activeResult="output" initialSql={"select 1;\nselect * from orders\nwhere user_id in (select id from users where n > (select avg(n) from users));"} />
    </Frame>
  ),
  play: async ({ canvasElement }) => {
    const ed = await storyEditor(canvasElement);
    ed.focus();
    ed.setPosition({ lineNumber: 3, column: 60 });
    ed.trigger("story", "dbtool.run", null);
    const chooser = await waitFor(() => canvasElement.querySelector<HTMLElement>(".stmt-chooser") ?? Promise.reject(new Error("no popup yet")), { timeout: 10000 });
    fireEvent.keyDown(chooser, { key: "ArrowDown" });
    await waitFor(() => expect(canvasElement.querySelector(".stmt-preview")).not.toBeNull(), { timeout: 10000 });
  },
};
/** A failed statement after the first: its error marked where the server points (its own marker, the message on hover with the
 * way out); Output keeps it, an edit or the next run clears the mark */
export const ConsoleRunError: S = {
  name: "Console — run error marked",
  render: () => (
    <Frame h={420}>
      <ConsolePane
        {...consoleProps} tabId="story-run-error" results={[]} activeResult="output" initialSql={"select 1;\nselect id, n\n  from no_such_table\n where n > 1;"}
        output={[
          { ts: "10:24:01", text: "[DEV] shop_app> select id, n\n  from no_such_table\n where n > 1", level: "sql" },
          { ts: "10:24:01", text: 'ERROR: relation "no_such_table" does not exist (position 21)', level: "error" },
        ]}
        onExecute={(_stmts, _explain, mark) => mark?.(0, { state: "error", out: "story", ts: "2026-11-07 10:24:01", text: 'ERROR: relation "no_such_table" does not exist', at: 20 })}
      />
    </Frame>
  ),
  play: async ({ canvasElement }) => {
    // Run the second statement (selected, so it runs without asking); the story's onExecute fails it at PostgreSQL's position 21
    const ed = await storyEditor(canvasElement);
    ed.focus();
    ed.setSelection(new monaco.Range(2, 1, 4, 13));
    ed.trigger("story", "dbtool.run", null);
    await waitFor(() => expect(canvasElement.querySelector(".squiggly-error")).not.toBeNull(), { timeout: 10000 });
    ed.setPosition({ lineNumber: 3, column: 8 });
  },
};
/** A script's Output longer than the pane: it follows the newest line while scrolled to the bottom; scrolled up, it stays put */
export const ConsoleLongOutput: S = {
  name: "Console — long Output",
  render: () => (
    <Frame h={420}>
      <ConsolePane
        tabId="story" target="dev" initialSql={"update orders set status = 'paid' where id = 1;"} connName="[DEV] shop_app" kind="postgres" dialect={dialectOf("postgres")} database="shop_app" schema="public"
        dbList={[]} schemaList={[]} running={false} loadingMore={false} results={[]} activeResult="output"
        output={[
          ...Array.from({ length: 40 }, (_, i) => [
            { ts: "10:24:01", text: `[DEV] shop_app> update orders set status = 'paid' where id = ${i + 1}`, level: "sql" as const },
            { ts: "10:24:01", text: "1 row affected in 2 ms", level: "info" as const },
          ]).flat(),
          { ts: "10:24:02", text: `[DEV] shop_app> insert into order_audit (order_id, payload) values (41, '{${Array.from({ length: 12 }, (_, k) => `"field_${k + 1}": "value ${k + 1}"`).join(", ")}}')`, level: "sql" },
          { ts: "10:24:02", text: "ERROR: value too long for type character varying(255)", level: "error" },
        ]}
        txManual={false} inTx={false}
        onChange={noop} onExecute={noop} onCancel={noop} onSetActiveResult={noop} onCaret={noop} onStatements={noop} onPin={noop} onCloseResult={noop} onFetchMore={noop} onSubmit={async () => {}} onExport={noop} onHistory={noop}
        onTxMode={noop} onCommit={noop} onRollback={noop} onLoadDbs={noop} onLoadSchemas={noop} onSwitchDb={noop} onSwitchSchema={noop} registerApi={noop} onClearOutput={noop} onError={noop} onLoadingChange={noop}
      />
    </Frame>
  ),
};
/** A console result from one table with its primary key (QueryResult.edit): editable as in a table tab, here with one pending edit */
const consoleUsers: QueryResult = {
  columns: [{ name: "id", typeName: "INT8" }, { name: "name", typeName: "VARCHAR" }, { name: "email", typeName: "TEXT" }],
  rows: [[1, "kim", "kim@example.com"], [2, "lee", null], [3, "park", "park@example.com"]],
  rowsAffected: 0, truncated: false, elapsedMs: 4, hasResultSet: true,
  edit: { schema: "public", table: "users", pk: ["id"], columns: ["id", "user_name", "email"] },
};
const consoleProps = {
  tabId: "story", target: "dev", connName: "[DEV] shop_app", kind: "postgres" as const, dialect: dialectOf("postgres"), database: "shop_app", schema: "public",
  dbList: [], schemaList: [], running: false, loadingMore: false, output: [], txManual: false, inTx: false,
  onChange: noop, onExecute: noop, onCancel: noop, onSetActiveResult: noop, onCaret: noop, onStatements: noop, onPin: noop, onCloseResult: noop, onFetchMore: noop, onSubmit: async () => {}, onExport: noop, onHistory: noop,
  onTxMode: noop, onCommit: noop, onRollback: noop, onLoadDbs: noop, onLoadSchemas: noop, onSwitchDb: noop, onSwitchSchema: noop, registerApi: noop, onClearOutput: noop, onError: noop, onLoadingChange: noop,
};
/** One toggling button per toolbar (#107): the console's ▶ is ■ in the same spot while it runs a statement (not for a result's
 * load-more); a grid's ↻ is ■ during each of its loads (a run, the load-more on scroll), and that ■ cancels only the fetch in flight */
function RunStopToolbars() {
  const label = (t: string) => <Text size="sm" tone="muted">{t}</Text>;
  // The grid fills a positioned box (as in a tab); a console needs room for its toolbar and a line of its editor
  const box = (h: number, child: React.ReactNode) => <div style={{ position: "relative", height: h, border: "1px solid var(--ui-border)" }}>{child}</div>;
  const grid = (running: boolean, loadingMore: boolean) =>
    box(110, <ResultGrid result={{ ...mixed, truncated: true }} running={running} loadingMore={loadingMore} query="select * from payment_check" onFetchMore={noop} onSubmit={async () => {}} onReload={noop} onCancel={noop} onExport={noop} />);
  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 6, padding: 12 }}>
      {label("Console — idle: ▶ Execute (⌘↩)")}
      {box(130, <ConsolePane {...consoleProps} tabId="story-idle" initialSql="select * from orders;" activeResult="output" results={[]} />)}
      {label("Console — running: ■ Cancel (⌘F2) in the same spot")}
      {box(130, <ConsolePane {...consoleProps} tabId="story-running" initialSql="select pg_sleep(5);" activeResult="output" results={[]} running />)}
      {label("Grid — idle: ↻ Reload Page (⌘r)")}
      {grid(false, false)}
      {label("Grid — loading (a run): ■ Cancel (⌘F2)")}
      {grid(true, false)}
      {label("Grid — loading more on scroll: ■ cancels the fetch, the rows stay")}
      {grid(false, true)}
    </div>
  );
}
export const ToolbarsRunStop: S = { name: "Toolbars — run and stop", render: () => <RunStopToolbars /> };
export const ToolbarsRunStopLight: S = { name: "Toolbars — run and stop, light", globals: { theme: "light" }, render: () => <RunStopToolbars /> };
export const ConsoleEditableResult: S = {
  name: "Console — editable result (pending edit)",
  render: () => (
    <Frame h={420}>
      <ConsolePane {...consoleProps} initialSql="select id, user_name as name, email from users;" activeResult="r1"
        results={[{ id: "r1", stmt: 0, num: 1, used: 1, title: "users", sql: "select id, user_name as name, email from users", kind: "result", result: consoleUsers, pinned: false }]} />
    </Frame>
  ),
  play: async ({ canvasElement }) => {
    const c = within(canvasElement);
    // After the editor took focus on mount: edit in the cell's own input
    await waitFor(() => {
      if (!canvasElement.querySelector(".monaco-editor .view-lines")) throw new Error("editor not mounted yet");
    });
    await userEvent.dblClick(await c.findByText("lee"));
    const input = await c.findByDisplayValue("lee");
    await userEvent.clear(input);
    await userEvent.type(input, "Lee{Enter}");
  },
};
/** #151: one result tab per statement, numbered by its place in the script ("2: payments"); the caret entering a statement shows its
 *  tab, a rerun replaces it, deleting the statement closes it. Statement 1's first result was pinned (📌): it no longer follows, and
 *  running statement 1 again opened the tab after it. Settings › Appearance › Console › Result tabs caps the unpinned ones */
const resultTabsPayments: QueryResult = {
  columns: [{ name: "id", typeName: "INT8" }, { name: "order_id", typeName: "INT8" }, { name: "method", typeName: "VARCHAR" }, { name: "amount", typeName: "NUMERIC" }],
  rows: Array.from({ length: 5 }, (_, i) => [i + 1, 1000 + i, ["card", "bank", "point"][i % 3], ((i * 53) % 400) + 10]),
  rowsAffected: 0, truncated: false, elapsedMs: 3, hasResultSet: true,
};
const resultTabsSql = "select id, user_name as name, email from users";
const ConsoleResultTabsScreen = () => (
  <Frame h={420}>
    <ConsolePane {...consoleProps} tabId="story-result-tabs" initialSql={`${resultTabsSql};\nselect * from payments limit 5;`} activeResult="r3"
      output={[
        { ts: "10:24:01", level: "sql", text: `[DEV] shop_app> ${resultTabsSql}` },
        { ts: "10:24:01", level: "info", text: "3 rows retrieved starting from 1 in 4 ms" },
        { ts: "10:24:09", level: "sql", text: "[DEV] shop_app> select * from payments limit 5" },
        { ts: "10:24:09", level: "info", text: "5 rows retrieved starting from 1 in 3 ms" },
      ]}
      results={[
        { id: "r1", stmt: null, num: 1, used: 1, title: "users", sql: resultTabsSql, kind: "result", result: consoleUsers, pinned: true },
        { id: "r2", stmt: 0, num: 1, used: 2, title: "users", sql: resultTabsSql, kind: "result", result: { ...consoleUsers, rows: consoleUsers.rows.slice(0, 2) }, pinned: false },
        { id: "r3", stmt: 1, num: 2, used: 3, title: "payments", sql: "select * from payments limit 5", kind: "result", result: resultTabsPayments, pinned: false },
      ]} />
  </Frame>
);
export const ConsoleResultTabs: S = { name: "Console — result tabs", render: () => <ConsoleResultTabsScreen /> };
export const ConsoleResultTabsLight: S = { name: "Console — result tabs, light", globals: { theme: "light" }, render: () => <ConsoleResultTabsScreen /> };
/** Read-only: the greyed-out edit buttons say why (QueryResult.readOnlyReason; here the key isn't in the result) */
export const ConsoleReadOnlyResult: S = {
  name: "Console — read-only result (reason)",
  render: () => {
    const { edit: _, ...rest } = consoleUsers;
    const sql = "select name, email from users";
    return (
      <Frame h={420}>
        <ConsolePane {...consoleProps} initialSql={sql + ";"} activeResult="r1"
          results={[{ id: "r1", stmt: 0, num: 1, used: 1, title: "users", sql, kind: "result", result: { ...rest, readOnlyReason: "Read-only: the result doesn't include the primary key of public.users (id)." }, pinned: false }]} />
      </Frame>
    );
  },
};
/** #102's join (QueryResult.editJoin): each table's cells by its own key, one users edit pending. idx and status come twice, each
 *  from its table; the computed column is dimmed with 🔒 and says why on hover; voc 2 has no user, so that side's cells say why on
 *  hover; Add / Delete Row are greyed out (rows aren't one table's) */
const vocJoin: QueryResult = {
  columns: ["idx", "user_idx", "status", "idx", "role", "status", "shout"].map((name, i) => ({ name, typeName: [0, 1, 3].includes(i) ? "INT8" : "VARCHAR" })),
  rows: [[1, 10, "open", 10, "member", "active", "MEMBER"], [2, 99, "new", null, null, null, null], [3, 11, "closed", 11, "admin", "active", "ADMIN"]],
  rowsAffected: 0, truncated: false, elapsedMs: 6, hasResultSet: true,
  editJoin: {
    tables: [{ schema: "crm", table: "voc", pk: ["idx"], pkAt: [0] }, { schema: "public", table: "users", pk: ["idx"], pkAt: [3] }],
    columns: [{ table: 0, column: "idx" }, { table: 0, column: "user_idx" }, { table: 0, column: "status" }, { table: 1, column: "idx" }, { table: 1, column: "role" }, { table: 1, column: "status" }, { readOnly: "Read-only: shout is computed, not a column of the table." }],
  },
};
const vocSql = "select vo.*, pu.idx, pu.role, pu.status, upper(pu.role) as shout from crm.voc vo left join users pu on vo.user_idx = pu.idx";
export const ConsoleJoinResult: S = {
  name: "Console — join result, edited per table",
  render: () => (
    <Frame h={420}>
      <ConsolePane {...consoleProps} initialSql={vocSql + ";"} activeResult="r1" results={[{ id: "r1", stmt: 0, num: 1, used: 1, title: "crm.voc", sql: vocSql, kind: "result", result: vocJoin, pinned: false }]} />
    </Frame>
  ),
  play: async ({ canvasElement }) => {
    const c = within(canvasElement);
    await waitFor(() => {
      if (!canvasElement.querySelector(".monaco-editor .view-lines")) throw new Error("editor not mounted yet");
    });
    await userEvent.dblClick(await c.findByText("member"));
    const input = await c.findByDisplayValue("member");
    await userEvent.clear(input);
    await userEvent.type(input, "admin{Enter}");
  },
};
/** A Production console (#106): it starts in Tx: Manual and says so once in Output; a change ran, so the transaction is pending (the
 *  red badge beside Commit / Roll back); left unused, the backend's reminder came (Output, the badge's "idle" and its hover) */
const prodReminder = 'A transaction on Production "[PROD] shop_app" has been open for 5 min without a statement: its changes aren\'t saved and the rows it changed stay locked. Commit or Roll back. The server ends it after 10 min idle (idle_in_transaction_session_timeout), and rolls it back.';
export const ConsoleProductionTransaction: S = {
  name: "Console — Production transaction pending, idle reminder",
  render: () => (
    <Frame h={420}>
      <ConsolePane {...consoleProps} connName="[PROD] shop_app" production txManual inTx txIdle={prodReminder} initialSql="update users set role = 'admin' where idx = 10;" activeResult="output" results={[]}
        output={[
          { ts: "2026-11-07 10:00:00", level: "info", text: "Production: this console starts in Tx: Manual, so changes stay pending until you Commit or Roll back. To start them in Auto, turn off \"Production: start consoles in Manual transaction mode\" for this data source (GUI: Data Source Properties › Options · TUI: the data source form, \"Production Manual\")." },
          { ts: "2026-11-07 10:00:12", level: "sql", text: "[PROD] shop_app> update users set role = 'admin' where idx = 10;" },
          { ts: "2026-11-07 10:00:12", level: "info", text: "1 row affected in 4 ms" },
          { ts: "2026-11-07 10:05:15", level: "warn", text: prodReminder },
        ]} />
    </Frame>
  ),
};
/** A console after its runs: each executed statement is marked on its first line (✓ done, ✗ failed, spinning while it runs; all three
 * shown together here). Hover a mark for when it ran and its result or error; click it for its line in Output */
function ConsoleMarks() {
  const [output, setOutput] = useState<OutputLine[]>([]);
  const [active, setActive] = useState("output");
  // The story runs the whole console once (the user's Query Execution setting would ask which statement); the setting is put back right away
  const [saved] = useState(() => {
    const v = localStorage.getItem("dbtool.execSettings");
    localStorage.setItem("dbtool.execSettings", JSON.stringify({ inside: "whole" }));
    return v;
  });
  useEffect(() => {
    if (saved === null) localStorage.removeItem("dbtool.execSettings");
    else localStorage.setItem("dbtool.execSettings", saved);
  }, [saved]);
  const runs: [StmtMark["state"], string][] = [["ok", "1 row retrieved starting from 1 in 4 ms"], ["error", 'ERROR: column "status" of relation "payment" does not exist'], ["running", ""]];
  return (
    <Frame h={420}>
      <ConsolePane
        tabId="story-marks" target="dev" initialSql={"select 1;\nupdate payment\n   set status = 'paid'\n where id = 42;\nselect pg_sleep(5);"} connName="[DEV] shop_app" kind="postgres" dialect={dialectOf("postgres")} database="shop_app" schema="public"
        dbList={[]} schemaList={[]} running loadingMore={false} results={[]} activeResult={active}
        output={output} txManual={false} inTx={false}
        onChange={noop}
        onExecute={(stmts, _explain, mark) => {
          const ts = "2026-11-04 10:24:01";
          setOutput(stmts.flatMap((s, i) => {
            const [state, text] = runs[i];
            mark?.(i, { state, out: `o${i}`, ts, text });
            return [{ ts, text: `[DEV] shop_app> ${s.sql}`, level: "sql" as const, stmt: `o${i}` }, ...(text ? [{ ts, text, level: state === "ok" ? ("info" as const) : ("error" as const) }] : [])];
          }));
        }}
        onCancel={noop} onSetActiveResult={setActive} onCaret={noop} onStatements={noop} onPin={noop} onCloseResult={noop} onFetchMore={noop} onSubmit={async () => {}} onExport={noop} onHistory={noop}
        onTxMode={noop} onCommit={noop} onRollback={noop} onLoadDbs={noop} onLoadSchemas={noop} onSwitchDb={noop} onSwitchSchema={noop}
        registerApi={(_id, a) => setTimeout(() => a.run())} onClearOutput={noop} onError={noop} onLoadingChange={noop}
      />
    </Frame>
  );
}
export const ConsoleGutterMarks: S = { name: "Console — gutter marks", render: () => <ConsoleMarks /> };
/** One Redis tab per data source (#108): the database picker (db0 · 7 keys) and key filter on top, folder counts beside the name, TTLs only for keys */
const RedisTab = () => (
  <Frame h={600}>
    <RedisBrowser target="rd" connId="rd" connName="[Redis] cache" database="db0" readOnly={false} production={false} onSwitchDb={noop} onStatus={noop} />
  </Frame>
);
export const Redis: S = { name: "Redis Browser", render: RedisTab };
/** Managed Redis (ElastiCache, Memorystore …) refuses CONFIG: the Config tab is greyed out; hover it for why and where the settings are */
export const RedisManaged: S = {
  name: "Redis Browser — managed Redis (Config greyed out)",
  beforeEach: () => {
    (globalThis as any).__mockRedis = { managed: true };
    return () => delete (globalThis as any).__mockRedis;
  },
  render: RedisTab,
};
/** Terminal: a hash as a field / value table, HELP from the bundled command table, completion with argument hints */
export const RedisTerminal: S = {
  name: "Redis Browser — Terminal",
  render: RedisTab,
  play: async ({ canvasElement }) => {
    const c = within(canvasElement);
    await userEvent.click(await c.findByRole("tab", { name: "Terminal" }));
    const input = await c.findByRole("textbox", { name: "Redis command" });
    await userEvent.type(input, "HGETALL user:1{Escape}{Enter}");
    await userEvent.type(input, "HELP HGET{Enter}");
    await userEvent.type(input, "HG");
  },
};
/** Terminal key names from a bounded SCAN: the key typed out comes first, and ↩ runs the line unless ↑↓ moved to another key (⇥ picks) */
export const RedisTerminalKeys: S = {
  name: "Redis Browser — Terminal key names",
  render: RedisTab,
  play: async ({ canvasElement }) => {
    const c = within(canvasElement);
    await userEvent.click(await c.findByRole("tab", { name: "Terminal" }));
    await userEvent.type(await c.findByRole("textbox", { name: "Redis command" }), "HGETALL user:1");
  },
};
/** #220 #222: the Redis tab as in the window, in the editor area (its Background image host), with the reconnect toasts and the status
 *  bar its loads write to; user:1 (a hash) picked */
function RedisScreen({ pick = "user:1" }: { pick?: string }) {
  const reconnect = waitingToast(useReconnect((s) => s.toasts));
  const [status, setStatus] = useState("");
  return (
    <div style={{ height: "100vh", display: "flex", flexDirection: "column", background: "var(--bg)" }}>
      <TabStrip className="tabs" activeKey="rd">
        <TabItem label="[Redis] cache [db0]" active onClose={noop} />
      </TabStrip>
      <div style={{ flex: 1, minHeight: 0 }}>
        <ThemeEditorArea>
          <div className="work-area" style={{ height: "100%" }}>
            <RedisBrowser target="rd" connId="rd" connName="[Redis] cache" database="db0" readOnly={false} production={false} initialKey={pick} onSwitchDb={noop} onStatus={setStatus} />
          </div>
        </ThemeEditorArea>
      </div>
      <ReconnectToasts />
      <StatusBar status={status} busy={reconnect ? { label: reconnect.message, since: reconnect.since, onCancel: () => cancelReconnect(reconnect.id) } : undefined} readOnly={false} onUpdate={noop} jobs={[]} />
    </div>
  );
}
const REFUSED = "Redis: Connection refused (os error 61)";
/** A Redis tab whose loads the mock holds or fails (window.__mockRedisSlow / __mockRedisFail / __mockReconnect, src/lib/mock.ts) */
const redisStory = (name: string, mock: Record<string, unknown>, light = false): S => ({
  name: `Redis Browser — ${name} (${light ? "light" : "dark"})`,
  globals: { theme: light ? "light" : "dark" },
  beforeEach: () => {
    Object.assign(globalThis, mock);
    return () => {
      for (const k of Object.keys(mock)) delete (globalThis as any)[k];
      useReconnect.setState({ toasts: [] });
    };
  },
  render: () => <RedisScreen />,
});
/** #220 Loading: the key list (SCAN) and the picked key's value each say Loading… with ■ (⌘F2 stops both), past a second how long;
 *  the toolbar's ⟳ is ■ meanwhile, as the grid's */
const SLOW = { __mockRedisSlow: { scan: true, overview: true, key: true } };
export const RedisLoading = redisStory("loading", SLOW);
export const RedisLoadingLight = redisStory("loading", SLOW, true);
/** #220 Failed: the reason in full with Retry where the keys and the value go, and on the status bar */
const FAILED = { __mockRedisFail: { scan: REFUSED, overview: REFUSED, key: REFUSED } };
export const RedisFailed = redisStory("failed with Retry", FAILED);
export const RedisFailedLight = redisStory("failed with Retry", FAILED, true);
/** #220 The key counts failed while the keys came: the picker shows the database alone, the line under the toolbar says why with Retry */
export const RedisKeyCountsFailed = redisStory("key counts failed", { __mockRedisFail: { overview: "Redis: NOPERM this user has no permissions to run the 'info' command" } });
/** #220 Reconnecting (#135): the loads wait on the source's tunnel; the toast and the status bar say so with the time and Cancel */
const RECONNECTING = { __mockReconnect: { id: "rd" } };
export const RedisReconnecting = redisStory("reconnecting", RECONNECTING);
export const RedisReconnectingLight = redisStory("reconnecting", RECONNECTING, true);
/** …and it couldn't: the toast keeps the reason with Retry, the key list and the value say it too */
export const RedisReconnectFailed = redisStory("reconnect failed", { __mockReconnect: { id: "rd", after: 1500, fail: "SSH connect timeout: bastion.example.com:22 didn't answer within 10s. Check the SSH server, then run it again." } });

/** #269 Keys too big to read whole (window.__mockRedisBig). A long string: its beginning, read-only, with its full size, why (ⓘ) and
 *  Load whole value; a big collection: its first 1,000 elements, read in pages, with Load more */
const redisBig = (name: string, pick: string, light = false): S => ({
  name: `Redis Browser — ${name} (${light ? "light" : "dark"})`,
  globals: { theme: light ? "light" : "dark" },
  beforeEach: () => {
    (globalThis as any).__mockRedisBig = true;
    return () => delete (globalThis as any).__mockRedisBig;
  },
  render: () => <RedisScreen pick={pick} />,
});
export const RedisLongString = redisBig("long string preview", "big_report");
export const RedisLongStringLight = redisBig("long string preview", "big_report", true);
export const RedisBigCollection = redisBig("big collection, paged", "big_visits");
export const RedisBigCollectionLight = redisBig("big collection, paged", "big_visits", true);
/** #269 Go to DDL of a key too big to read whole: the commands for its first 10,000 elements (500 per command), the first lines
 *  saying so. The text as the DDL tab shows it (the mock's object_ddl) */
const BIG_KEY_DDL = `# Only the first 10000 of 200000 fields: this recreates a part of the key.\n# Go to DDL reads at most 10000 elements and 4.0 MB of a key.\n# Copy the whole key with DUMP / RESTORE.\n${["000001 0 user:000002 37 user:000003 74", "000501 0 user:000502 37 user:000503 74", "001001 0 user:001002 37 user:001003 74"].map((x) => `HSET big_visits user:${x} …`).join("\n")}\n…`;
const redisDdl = (light = false): S => ({
  name: `Redis key DDL — big key, note (${light ? "light" : "dark"})`,
  globals: { theme: light ? "light" : "dark" },
  render: () => (
    <div style={{ height: "100vh", display: "flex", flexDirection: "column", background: "var(--bg)" }}>
      <TabStrip className="tabs" activeKey="d">
        <TabItem label="big_visits [DDL]" active onClose={noop} />
      </TabStrip>
      <div className="tb-info" style={{ padding: "6px 10px" }}>DDL · read-only</div>
      <SqlBlock sql={BIG_KEY_DDL} kind="redis" />
    </div>
  ),
});
export const RedisKeyDdlNote = redisDdl();
export const RedisKeyDdlNoteLight = redisDdl(true);

/** #222 The theme's Background image in a Redis tab, as in a table tab: the key list, the value grids and the terminal let it through,
 *  the selection is a tint (70%, as the grid's); the grid's header, the key list's head and foot, the key bar and the tab strip stay
 *  opaque. `span`: the editor area's one picture (the default) or the tab's own */
function RedisImage({ light, span }: { light: boolean; span: "area" | "pane" }) {
  useEffect(() => {
    const base = BUILT_IN.find((t) => t.id === (light ? "light" : "dark"))!;
    // After the Storybook theme decorator's own previewTheme (it runs after the story's effects)
    const t = setTimeout(() => previewTheme({ ...base, images: { background: { ...SAMPLE_BACKGROUND, opacity: 35, span } } }));
    return () => (clearTimeout(t), previewTheme(base));
  }, [light, span]);
  return <RedisScreen />;
}
const redisImage = (light: boolean, span: "area" | "pane" = "area"): S => ({
  name: `Redis Browser — Background image${span === "pane" ? " per pane" : ""} (${light ? "light" : "dark"})`,
  globals: { theme: light ? "light" : "dark" },
  render: () => <RedisImage light={light} span={span} />,
});
export const RedisImageDark = redisImage(false);
export const RedisImageLight = redisImage(true);
export const RedisImagePane = redisImage(false, "pane");
/** The same with the Terminal open: a hash reply as a table over the image */
export const RedisImageTerminal: S = {
  ...redisImage(false),
  name: "Redis Browser — Background image, Terminal (dark)",
  play: async ({ canvasElement }) => {
    const c = within(canvasElement);
    await userEvent.click(await c.findByRole("tab", { name: "Terminal" }));
    await userEvent.type(await c.findByRole("textbox", { name: "Redis command" }), "HGETALL user:1{Escape}{Enter}");
  },
};
const WS_NAMES = ["Default", "Reports", "Billing", "Analytics", "Ops", "Support", "Growth", "Search", "Mobile", "Payments"];
/** The rail at a fixed window height: n workspaces, the 2nd current. Keymap and Settings stay at the bottom while the list scrolls */
const Rail = ({ n, h = 420 }: { n: number; h?: number }) => {
  const list = Array.from({ length: n }, (_, i) => ({ id: `w${i}`, name: i < WS_NAMES.length ? WS_NAMES[i] : `Workspace ${i + 1}`, connIds: [] }));
  return (
    <div style={{ height: h, display: "flex", border: "1px solid var(--ui-border)", width: "fit-content" }}>
      <WorkspaceBar
        list={list}
        current="w1"
        counts={Object.fromEntries(list.map((w, i) => [w.id, i % 4]))}
        shortcut={(n) => `⌘${n}`}
        onSwitch={noop}
        onNew={noop}
        onRename={noop}
        onDelete={noop}
        onKeymap={noop}
        onSettings={noop}
      />
    </div>
  );
};
export const Workspaces: S = { name: "Workspace rail", render: () => <Rail n={2} /> };
export const WorkspacesMany: S = { name: "Workspace rail — 30 workspaces (list scrolls, footer stays)", render: () => <Rail n={30} /> };
export const WorkspacesLight: S = { name: "Workspace rail — light", globals: { theme: "light" }, render: () => <Rail n={30} /> };
export const WorkspacesHc: S = { name: "Workspace rail — high contrast", globals: { theme: "hc" }, render: () => <Rail n={30} /> };
/** What focused grids tell the status bar (as ResultGrid does): the cell or the selection (1-based rows and columns), the selected
 *  cells' stats, the current cell for Size (its table column's declared type, when known), the shown columns */
const sp = (first: number, last = first, count = last - first + 1) => ({ first, last, count });
const CELL_3_5: GridStatus = { pos: [sp(3), sp(5)], shown: [3, 8, 14] };
const SB_NULLS: GridStatus = { pos: [sp(30, 51), sp(6)], stats: { notNull: 4, nums: 0, sum: 0, min: 0, max: 0 }, shown: [1, 9, 14] };
const SB_NUMBERS: GridStatus = { pos: [sp(3, 42), sp(5, 7)], stats: { notNull: 120, nums: 120, sum: 1284930.5, min: 1, max: 98400 }, shown: [4, 11, 14] };
const SB_SCATTERED: GridStatus = { pos: [sp(1, 30, 22), sp(3)], stats: { notNull: 22, nums: 0, sum: 0, min: 0, max: 0 } };
const SB_CELL_PG: GridStatus = { kind: "postgres", pos: [sp(3), sp(4)], cell: { typeName: "VARCHAR", value: "Grüße ☕", column: { dataType: "character varying(8)" } } };
const SB_CELL_MY: GridStatus = { kind: "mysql", pos: [sp(3), sp(4)], cell: { typeName: "VARCHAR", value: "Grüße ☕", column: { dataType: "varchar(8)", charset: "utf8mb4" } } };
const SB_CELL_CONSOLE: GridStatus = { kind: "postgres", pos: [sp(2), sp(1)], cell: { typeName: "VARCHAR", value: "Grüße ☕" } };
const SB_ALL: StatusItemId[] = ["notNull", "sum", "avg", "min", "max", "size", "shownColumns", "position"];
const SbCaption = ({ children }: { children: string }) => (
  <Text tone="muted" size="sm">
    {children}
  </Text>
);
/** Status bar, information only (#107, #132): status text, transfers, update badge, then the focused grid's items, each its own segment
 * (muted name, value, a thin divider, no hover title): Position (the cell, or the selected rows and columns) and Shown columns by
 * default, Not null / Sum / Avg / Min / Max / Size when turned on; the focused editor's Ln, Col; Read-only; UTF-8. While the focused tab
 * runs or loads more rows, the running indicator (bar · what · elapsed) takes the status text's place; hovering it shows ✕, which
 * cancels (shown hovered in the last two) */
export const StatusBarStory: S = {
  name: "Status bar",
  render: () => (
    <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
      <style>{".sb-hovered .rb-cancel { visibility: visible; }"}</style>
      <SbCaption>Defaults (Position, Shown columns): one cell of a grid</SbCaption>
      <StatusBar status="3000+ rows retrieved" readOnly={false} onUpdate={noop} jobs={[]} widgets={{ grid: CELL_3_5 }} />
      <SbCaption>22 cells in one column, 18 of them NULL, Not null turned on</SbCaption>
      <StatusBar status="500 rows retrieved in 38 ms" readOnly={false} onUpdate={noop} jobs={[]} widgets={{ grid: SB_NULLS }} items={["notNull", "shownColumns", "position"]} />
      <SbCaption>40 rows × 3 numeric columns, Sum / Avg / Min / Max turned on</SbCaption>
      <StatusBar status="500 rows retrieved in 38 ms" readOnly={false} onUpdate={noop} jobs={[]} widgets={{ grid: SB_NUMBERS }} items={["sum", "avg", "min", "max", "shownColumns", "position"]} />
      <SbCaption>⌘-clicked rows that aren't one range</SbCaption>
      <StatusBar status="500 rows retrieved in 38 ms" readOnly={false} onUpdate={noop} jobs={[]} widgets={{ grid: SB_SCATTERED }} items={["notNull", "shownColumns", "position"]} />
      <SbCaption>Size: one cell in a PostgreSQL table tab (users.nickname varchar(8)): its bytes and the column's limit</SbCaption>
      <StatusBar status="Table users opened" readOnly={false} onUpdate={noop} jobs={[]} widgets={{ grid: SB_CELL_PG }} items={["size", "shownColumns", "position"]} />
      <SbCaption>The same cell in a MySQL table tab (utf8mb4), Read-only data source</SbCaption>
      <StatusBar status="Table users opened" readOnly onUpdate={noop} jobs={[]} widgets={{ grid: SB_CELL_MY }} items={["size", "shownColumns", "position"]} />
      <SbCaption>A console result's column not mapped to a table column: the bytes only</SbCaption>
      <StatusBar status="1 statement executed in 12 ms" readOnly={false} onUpdate={noop} jobs={[]} widgets={{ grid: SB_CELL_CONSOLE }} items={["size", "shownColumns", "position"]} />
      <SbCaption>The console editor focused (its own position), an update offered</SbCaption>
      <StatusBar status="1 statement executed in 12 ms" readOnly update="0.3.1" onUpdate={noop} jobs={[]} widgets={{ pos: "Ln 2, Col 11" }} />
      <StatusBar status="1 statement executed in 12 ms" readOnly={false} onUpdate={noop} jobs={[]} widgets={{ pos: "Ln 2, Col 11 (8 chars)" }} />
      <StatusBar status="Table users opened" readOnly={false} onUpdate={noop} jobs={[]} />
      <div className="sb-hovered">
        <StatusBar status="" busy={{ label: "Executing", since: Date.now() - 3400, onCancel: noop }} readOnly={false} onUpdate={noop} jobs={[]} widgets={{ pos: "Ln 2, Col 11" }} />
      </div>
      <div className="sb-hovered">
        <StatusBar status="" busy={{ label: "Loading more rows", since: Date.now() - 800, onCancel: noop }} readOnly={false} onUpdate={noop} jobs={[]} widgets={{ grid: CELL_3_5 }} />
      </div>
    </div>
  ),
};
/** Right-click the status bar (or click an item): the checklist of items by group, Restore Defaults; it stays open while items are
 *  toggled (↑↓ move, Space or ↩ toggles, Esc closes). The same setting as Settings › Appearance › Data grid › Status bar and the TUI's ⌃k › Status
 *  Bar Items… (settings.json, here the mock's) */
export const StatusBarMenu: S = {
  name: "Status bar — items checklist",
  render: () => (
    <div style={{ display: "flex", flexDirection: "column", justifyContent: "flex-end", height: 520 }}>
      <StatusBar status="500 rows retrieved in 38 ms" readOnly={false} onUpdate={noop} jobs={[]} widgets={{ grid: SB_NUMBERS }} />
    </div>
  ),
  play: async ({ canvasElement }) => {
    const bar = canvasElement.querySelector(".statusbar")!;
    const r = bar.getBoundingClientRect();
    fireEvent.contextMenu(bar, { clientX: r.right - 420, clientY: r.top });
    await waitFor(() => expect(document.querySelector(".sb-menu")).toBeTruthy());
  },
};
/** Narrow windows, every item on: the status text shrinks to 140 px, then UTF-8, the column limit, Max, Min, Avg, Sum, Not null, Size,
 *  Shown columns go; Position and Read-only stay (the text gives way) */
export const StatusBarNarrow: S = {
  name: "Status bar — narrow widths",
  render: () => (
    <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
      {[1260, 1000, 800, 640, 480, 360].map((w) => (
        <div key={w} style={{ width: w, display: "flex", flexDirection: "column", gap: 4 }}>
          <SbCaption>{`${w} px`}</SbCaption>
          <StatusBar status="500 rows retrieved in 38 ms" readOnly onUpdate={noop} jobs={[]} widgets={{ grid: SB_NUMBERS }} items={SB_ALL} />
          <StatusBar status="Table users opened" readOnly={false} onUpdate={noop} jobs={[]} widgets={{ grid: { ...SB_CELL_PG, shown: [1, 8, 12] } }} items={SB_ALL} />
        </div>
      ))}
    </div>
  ),
};
export const StatusBarLight: S = { ...StatusBarStory, name: "Status bar — light", globals: { theme: "light" } };

// ───────── Import Data Sources (#63): the real flow on the mock backend ─────────
/** Explorer ⋮ › Import Data Sources ▸ (opened by hovering it): the locations found, newest IDE version first, the count, the path as the
 * tooltip; then File… and Folder… (the native pickers pick one or the other) */
function ImportMenu() {
  const a = useConnActions({ conns: CONNS, refresh: async () => {}, setStatus: noop });
  return (
    <div style={{ position: "relative", height: 260, width: 640 }}>
      <span className="menu-anchor" style={{ position: "absolute", left: 220, top: 8 }}>
        <Menu items={[{ label: "Export Data Sources…", action: noop }, { label: "Import Data Sources", submenu: a.importItems() }]} onClose={noop} />
      </span>
    </div>
  );
}
export const ImportSubmenu: S = {
  name: "Import Data Sources ▸ (explorer ⋮)",
  render: () => <ImportMenu />,
  play: async ({ canvasElement }) => {
    const c = within(canvasElement);
    await waitFor(async () => {
      await userEvent.hover(c.getByText("Import Data Sources"));
      await expect(c.getByText("DataGrip 2025.2 · global  (7)")).toBeTruthy();
    });
  },
};

/** The import confirm: one row per source, a checkbox on each added row (unchecked = left out), skipped rows with the reason;
 * Import N counts the checked rows and is disabled at 0 */
function ImportFlow({ from }: { from: { path: string } | { folder: boolean } }) {
  const a = useConnActions({ conns: CONNS, refresh: async () => {}, setStatus: noop });
  useEffect(() => void a.importFrom(from), []);
  return <ConfirmHost />;
}
const DG = "/Users/me/Library/Application Support/JetBrains/DataGrip2025.2/options";
export const ImportPreview: S = { name: "Import Data Sources — preview with checkboxes", render: () => <ImportFlow from={{ path: DG }} /> };
export const ImportPreviewLight: S = { name: "Import Data Sources — preview (light)", globals: { theme: "light" }, render: () => <ImportFlow from={{ path: DG }} /> };
/** Every source skipped: a notice (OK only) with the rows */
export const ImportNothing: S = {
  name: "Import Data Sources — nothing importable (notice)",
  render: () => {
    (window as any).__mockImportAllSkipped = true;
    useEffect(() => () => void ((window as any).__mockImportAllSkipped = false), []);
    return <ImportFlow from={{ path: DG }} />;
  },
};
/** A file that can't be parsed: where, and that nothing was imported */
export const ImportError: S = {
  name: "Import Data Sources — a file that can't be read",
  render: () => {
    (window as any).__mockImportPick = "broken";
    useEffect(() => () => void ((window as any).__mockImportPick = undefined), []);
    return <ImportFlow from={{ folder: false }} />;
  },
};

/** #135 Reconnect: a table tab opened at once (Loading… in it) while its source reconnects through AWS SSM. The status bar's running
 *  indicator says so with the time; the toast (bottom right, above the status bar) has Cancel, past 10 s why, and on failure the reason
 *  and Retry. `waited`: seconds already waited (the clock runs on) */
function ReconnectScreen({ phase, waited = 3.2 }: { phase: ReconnectToast["phase"]; waited?: number }) {
  const [since] = useState(() => Date.now() - waited * 1000);
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const h = setInterval(() => setNow(Date.now()), 100);
    return () => clearInterval(h);
  }, []);
  const name = "[PROD] orders";
  const t: ReconnectToast =
    phase === "waiting"
      ? { phase, id: "prod", message: `Reconnecting ${name} through AWS SSM`, slow: "Taking longer than usual: after the Mac sleeps, the AWS SSM session can take a while to come back.", since }
      : phase === "failed"
        ? { phase, id: "prod", title: `Couldn't reconnect ${name} through AWS SSM`, reason: "aws ssm start-session: TargetNotConnected — i-0a1b2c3d4e5f is not connected. Check that the instance is running and its SSM agent is online." }
        : { phase, id: "prod", text: `Cancelled while reconnecting ${name} through AWS SSM.` };
  const status = t.phase === "failed" ? `${t.title}: ${t.reason}` : t.phase === "cancelled" ? t.text : "";
  return (
    <div style={{ height: "100vh", display: "flex", flexDirection: "column", background: "var(--bg)" }}>
      <TabStrip className="tabs" activeKey="t">
        <TabItem label="payment" icon={<TableIcon />} active onClose={noop} />
      </TabStrip>
      <div style={{ position: "relative", flex: 1 }}>
        <TableEditor where="" orderBy="" running={phase === "waiting"} error={null} result={null} query="SELECT * FROM public.payment;" loadingMore={false}
          onApply={noop} onCancel={noop} onFetchMore={noop} onSubmit={async () => {}} onExportCsv={noop} onDdl={noop} onCopyQueryToConsole={noop} />
      </div>
      <Toasts>
        <ReconnectToastView t={t} now={now} onCancel={noop} onRetry={noop} onClose={noop} />
      </Toasts>
      <StatusBar status={status} busy={t.phase === "waiting" ? { label: t.message, since, onCancel: noop } : undefined} readOnly={false} onUpdate={noop} jobs={[]} />
    </div>
  );
}
const reconnectStory = (name: string, phase: ReconnectToast["phase"], light: boolean, waited?: number): S => ({
  name: `Reconnect — ${name} (${light ? "light" : "dark"})`,
  globals: { theme: light ? "light" : "dark" },
  render: () => <ReconnectScreen phase={phase} waited={waited} />,
});
export const ReconnectWaiting = reconnectStory("table tab waiting", "waiting", false);
export const ReconnectWaitingLight = reconnectStory("table tab waiting", "waiting", true);
export const ReconnectSlow = reconnectStory("slow (over 10 s)", "waiting", false, 14);
export const ReconnectSlowLight = reconnectStory("slow (over 10 s)", "waiting", true, 14);
export const ReconnectFailed = reconnectStory("failed, reason and Retry", "failed", false);
export const ReconnectFailedLight = reconnectStory("failed, reason and Retry", "failed", true);
export const ReconnectCancelled = reconnectStory("cancelled", "cancelled", false);
export const ReconnectCancelledLight = reconnectStory("cancelled", "cancelled", true);

// ───────── Dialogs in a small window (#196) ─────────
// Each dialog in an 800×500 window (1024×600 in Controls) with long content: the title and the footer's buttons stay in view and
// only the body scrolls, also for the fixed-size dialogs
// The theme is the toolbar's (not the story's), to see each one in every theme
const small = (name: string, s: S): S => ({ ...s, ...inSmallWindow, globals: undefined, name: `Small window — ${name}` });
export const SmallDataSourceSsmError = small("Data Source, long Test Connection error", EditDataSourceSsmError);
export const SmallDataSourceOptions = small("Data Source, Options tab", AdminReportsOnDark);
export const SmallSettingsDataGrid = small("Settings, Data grid", SettingsDataGrid);
export const SmallSettingsKeymap = small("Settings, Keymap", SettingsKeymap);
export const SmallKeymap = small("Keymap Reference", Keymap);
export const SmallHistory = small("Query History, 60 queries", {
  ...History,
  beforeEach: () => {
    (globalThis as any).__mockHistoryRows = 60;
    return () => void delete (globalThis as any).__mockHistoryRows;
  },
});
export const SmallExport = small("Export Data", Export);
export const SmallGenerateData = small("Generate Test Data", GenerateData);
export const SmallFindInData = small("Full-text Search", FindInData);
export const SmallImport = small("Import Data", Import);
export const SmallUpdate = small("Update, many versions", {
  render: () => (
    <UpdateDialog
      info={{ current: "0.2.5", latest: { version: "0.3.9", url: "https://github.com/Hkhyyy/qurry/releases/tag/v0.3.9", notes: "", assets: [] }, changes: Array.from({ length: 10 }, (_, i) => ({ version: `0.3.${9 - i}`, changes: ["[feat] Data tools, result chart and Production safety", "[fix] The explorer scrolls sideways", "[fix] A long Test Connection error stays inside the dialog"] })) } as never}
      onClose={noop}
    />
  ),
});
export const SmallTextInput = small("Text input (askTextChoice)", { render: () => <OpenTextDialog /> });
function OpenTextDialog() {
  useEffect(() => void askTextChoice("Save as Snippet", "orders of one user", ["This data source", "Every data source", "This workspace"]), []);
  return <TextDialog />;
}
