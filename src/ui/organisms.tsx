/**
 * Organisms: chunks assembled from molecules — toolbars, dialogs, confirm boxes, menus, popovers, lists, tables, form grids.
 * Spec in README.md
 */
import { Children, CSSProperties, FocusEvent, HTMLAttributes, InputHTMLAttributes, KeyboardEvent, MouseEvent as ReactMouseEvent, PointerEvent, ReactNode, Ref, RefObject, TdHTMLAttributes, useEffect, useLayoutEffect, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { Button, Checkbox, IconButton, Spacer, TextInput } from "./atoms";
import { cx } from "./cx";
import { DetailRow, EmptyState, ListItem, MenuItem, MenuLabel, MenuSeparator, SearchField, SectionTitle } from "./molecules";
import { clampDrag, listKey, matchOptions, menuKey, placePopup, topOf } from "./popup";

// ───────── Toolbar ─────────
export function Toolbar({ children, className, ...rest }: HTMLAttributes<HTMLDivElement>) {
  return (
    <div className={cx("ui-toolbar", className)} role="toolbar" {...rest}>
      {children}
    </div>
  );
}

// ───────── Moving a floating window ─────────
/** A press here is the control's, not a drag */
const NOT_A_HANDLE = "button, input, select, textarea, a, label, [role=button], [role=tab], .ui-search";
/**
 * A floating window (Modal, Popover) moved by dragging its title bar or header (`handle`, spread on it; not its controls), always
 * inside the browser window, also when that is resized. `style` places it; it opens in its usual place each time (offset 0). The press
 * keeps the focus where it was (typing and the keys go on as before) and still reaches what closes on a click outside (an open ⓘ)
 */
function useDrag(box: RefObject<HTMLElement | null>) {
  const [off, setOff] = useState({ x: 0, y: 0 });
  const offRef = useRef(off);
  offRef.current = off;
  const drag = useRef<{ x: number; y: number; off: { x: number; y: number }; base: { left: number; top: number; width: number; height: number } } | null>(null);
  /** Where the window is at offset 0 */
  const base = () => {
    const r = box.current!.getBoundingClientRect();
    return { left: r.left - offRef.current.x, top: r.top - offRef.current.y, width: r.width, height: r.height };
  };
  const view = () => ({ width: window.innerWidth, height: window.innerHeight });
  // Back inside when the browser window shrinks or the box grows (a moved dialog whose content then got longer)
  useEffect(() => {
    const onResize = () =>
      box.current &&
      setOff((o) => {
        const c = clampDrag(o, base(), view());
        return c.x === o.x && c.y === o.y ? o : c;
      });
    window.addEventListener("resize", onResize);
    const ro = new ResizeObserver(onResize);
    if (box.current) ro.observe(box.current);
    return () => {
      window.removeEventListener("resize", onResize);
      ro.disconnect();
    };
  }, []);
  const grab = (t: EventTarget) => !(t as Element).closest(NOT_A_HANDLE);
  const handle = {
    onMouseDown: (e: ReactMouseEvent) => grab(e.target) && e.preventDefault(),
    onPointerDown: (e: PointerEvent<HTMLElement>) => {
      if (e.button !== 0 || !grab(e.target)) return;
      e.currentTarget.setPointerCapture(e.pointerId);
      drag.current = { x: e.clientX, y: e.clientY, off: offRef.current, base: base() };
    },
    onPointerMove: (e: PointerEvent) => {
      const d = drag.current;
      if (d) setOff(clampDrag({ x: d.off.x + e.clientX - d.x, y: d.off.y + e.clientY - d.y }, d.base, view()));
    },
    onPointerUp: () => (drag.current = null),
    onPointerCancel: () => (drag.current = null),
  };
  // `translate` adds to a `transform` the window may have (a Popover's centering)
  return { handle, style: off.x || off.y ? { translate: `${off.x}px ${off.y}px` } : undefined };
}

// ───────── Dialog ─────────
export type ModalSize = "sm" | "md" | "lg" | "xl";
/**
 * Dialog. Closes on Esc · outside click; moved by dragging its title bar, inside the window (opens in its place each time). The footer is right-aligned (Cancel → primary button).
 * layer="dialog" is a confirm · input box shown above other modals
 */
export function Modal(p: {
  title: ReactNode;
  onClose: () => void;
  children: ReactNode;
  footer?: ReactNode;
  size?: ModalSize;
  className?: string;
  layer?: "modal" | "dialog";
  tone?: "danger";
  /** Don't close on outside click (forms being filled in) */
  stickyBackdrop?: boolean;
  /** Fixed size: the window keeps its size when switching tabs or loading content (scrolls inside if it overflows) */
  fixed?: boolean;
  headExtra?: ReactNode;
  onKeyDown?: (e: KeyboardEvent<HTMLDivElement>) => void;
  bodyClassName?: string;
}) {
  // Take focus when opened (unless an autoFocus inside got it first) — so Esc · Enter always go to this window; opened under a window in
  // a higher layer (the Update dialog under a confirm), leave the focus up there. Closed, give it back to where it was (read while
  // rendering, before an autoFocus inside moves it) when that is in the window now on top, else to that window; unless something else
  // has taken it since
  const box = useRef<HTMLDivElement>(null);
  const [opener] = useState(() => document.activeElement);
  useEffect(() => {
    const el = box.current;
    const top = topModal();
    const back = (to: HTMLElement | undefined) => (opener instanceof HTMLElement && opener.isConnected && (!to || to.contains(opener)) ? opener : to)?.focus();
    if (el && top && layer(top) > layer(el)) {
      if (el.contains(document.activeElement)) back(top);
    } else if (el && !el.contains(document.activeElement)) el.focus();
    return () => {
      // Still in the document: StrictMode's trial unmount, not a close
      if (el?.isConnected) return;
      if (!document.activeElement || document.activeElement === document.body) back(topModal());
    };
  }, [opener]);
  // Tab · ⇧Tab stay inside: past the last control (or before the first) the focus lands on an edge stop and goes round to the other end.
  // Edge stops instead of counting controls, because WebKit's Tab skips some (buttons, radios) and ⌥Tab doesn't
  const wrap = (toLast: boolean) => {
    const all = [...(box.current?.querySelectorAll<HTMLElement>(TABBABLE) ?? [])].filter((e) => e.getClientRects().length > 0);
    ((toLast ? all[all.length - 1] : all[0]) ?? box.current)?.focus();
  };
  // Esc closes the top window also when nothing has the focus (the focused button went away, e.g. one that switched the page): the one
  // in the highest layer (a confirm over a dialog), then the last opened
  const close = useRef(p.onClose);
  close.current = p.onClose;
  useEffect(() => {
    const key = (e: globalThis.KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented || (document.activeElement && document.activeElement !== document.body)) return;
      if (topModal() !== box.current) return;
      e.preventDefault();
      close.current();
    };
    document.addEventListener("keydown", key);
    return () => document.removeEventListener("keydown", key);
  }, []);
  const drag = useDrag(box);
  return (
    <div className={cx("ui-backdrop", "for-modal", p.layer === "dialog" && "layer-dialog")} onMouseDown={p.stickyBackdrop ? undefined : p.onClose}>
      <span tabIndex={0} className="ui-focus-edge" onFocus={() => wrap(true)} />
      <div
        ref={box}
        tabIndex={-1}
        role="dialog"
        aria-modal="true"
        className={cx("ui-modal", p.size && p.size !== "md" && `size-${p.size}`, p.fixed && "fixed", p.tone && `tone-${p.tone}`, p.className)}
        style={drag.style}
        onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          // Don't leak to app-wide shortcuts
          e.stopPropagation();
          p.onKeyDown?.(e);
          if (e.key === "Escape" && !e.defaultPrevented) p.onClose();
        }}
      >
        <div className="ui-modal-head" {...drag.handle}>
          <div className="ui-modal-title" title={typeof p.title === "string" ? p.title : undefined}>
            {p.title}
          </div>
          {p.headExtra && <Spacer />}
          {p.headExtra}
        </div>
        <div className={cx("ui-modal-body", p.bodyClassName)}>{p.children}</div>
        {p.footer && <div className="ui-modal-foot">{p.footer}</div>}
      </div>
      <span tabIndex={0} className="ui-focus-edge" onFocus={() => wrap(false)} />
    </div>
  );
}
/** The open dialog on top: the one in the highest layer (a confirm over a dialog), then the last opened */
const layer = (m: HTMLElement) => Number(getComputedStyle(m.parentElement ?? m).zIndex) || 0;
const topModal = () => topOf([...document.querySelectorAll<HTMLElement>(".ui-modal[aria-modal='true']")], layer);
/** What Tab can reach inside a dialog (enabled, not taken out with tabindex=-1) */
const TABBABLE = ["a[href]", "button", "input", "select", "textarea", "[tabindex]"].map((s) => `${s}:not([tabindex='-1']):not(:disabled)`).join(", ");

/** Backdrop behind popups (search · switcher · quick docs). Clicking outside closes. clear = no dimming */
export function Overlay({ onClose, variant, children, onKeyDown }: { onClose: () => void; variant?: "clear" | "light"; children: ReactNode; onKeyDown?: (e: KeyboardEvent<HTMLDivElement>) => void }) {
  return (
    <div className={cx("ui-backdrop", variant && `overlay-${variant}`)} onMouseDown={onClose} onKeyDown={onKeyDown}>
      {children}
    </div>
  );
}

/** Floating panel (Search Everywhere · switcher · Go to …): title / header · body (list) · hint at the bottom. Moved by dragging its title
 *  or header (not the search field or other controls there), as a Modal */
export function Popover({ title, head, foot, children, className, width }: { title?: ReactNode; head?: ReactNode; foot?: ReactNode; children: ReactNode; className?: string; width?: number }) {
  const box = useRef<HTMLDivElement>(null);
  const drag = useDrag(box);
  return (
    <div ref={box} className={cx("ui-popover", className)} style={{ width, ...drag.style }} onMouseDown={(e) => e.stopPropagation()}>
      {(title || head) && (
        <div className="ui-popover-head" {...drag.handle}>
          {title && <div className="ui-popover-title">{title}</div>}
          {head}
        </div>
      )}
      {children}
      {foot && <div className="ui-popover-foot">{foot}</div>}
    </div>
  );
}

// ───────── List ─────────
/** Multi-row list (holds ListItems). empty when empty. scroll area · bordered box (boxed) */
export function List({ children, empty, boxed, className, listRef, style }: { children?: ReactNode; empty?: ReactNode; boxed?: boolean; className?: string; listRef?: Ref<HTMLDivElement>; style?: CSSProperties }) {
  const isEmpty = !children || (Array.isArray(children) && children.flat().filter(Boolean).length === 0);
  return (
    <div className={cx("ui-list", boxed && "boxed", className)} role="listbox" ref={listRef} style={style}>
      {isEmpty && empty ? <EmptyState>{empty}</EmptyState> : children}
    </div>
  );
}
/** Group heading inside a list (Actions · Files · Database) */
export const ListGroup = SectionTitle;

/** One row of a CheckListPopover: its label (what the search matches), a hint after it and a mark at the right */
export type CheckItem = { key: string; label: string; hint?: string; mark?: string; checked: boolean };

/**
 * A popover over a backdrop with a search field and one checkbox per item (the result grid's Columns…). Typing filters by label;
 * ↑↓ move, ↩ toggles the highlighted row, a click toggles a row, ⎋ or a click outside closes. `action`: a button in the footer
 * (Show All). The list keeps its height while filtering, so the popover doesn't jump
 */
export function CheckListPopover({ title, items, onToggle, action, onClose }: {
  title: string;
  items: CheckItem[];
  onToggle: (key: string, checked: boolean) => void;
  action?: { label: string; onClick: () => void; disabled?: boolean };
  onClose: () => void;
}) {
  const [q, setQ] = useState("");
  const [active, setActive] = useState(0);
  const shown = items.filter((it) => it.label.toLowerCase().includes(q.trim().toLowerCase()));
  const at = Math.min(active, Math.max(shown.length - 1, 0));
  const toggle = (it: CheckItem) => onToggle(it.key, !it.checked);
  // ⎋ wherever the focus is (WebKit doesn't focus a clicked checkbox, so it may be on the page), and only this closes
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  useEffect(() => {
    const onKey = (e: globalThis.KeyboardEvent) => e.key === "Escape" && (e.preventDefault(), e.stopPropagation(), closeRef.current());
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);
  return (
    <Overlay variant="clear" onClose={onClose}>
      <Popover
        className="ui-checklist"
        width={320}
        title={title}
        head={
          <SearchField
            className="popover-search"
            autoFocus
            value={q}
            placeholder="Search"
            aria-label={`Search ${title.replace(/…$/, "").toLowerCase()}`}
            onChange={(e) => (setQ(e.target.value), setActive(0))}
            onKeyDown={(e) => {
              e.stopPropagation();
              const k = listKey(e.key, at, shown.length);
              if (k === null || k === "close") return;
              e.preventDefault();
              if (k === "pick") toggle(shown[at]);
              else setActive(k);
            }}
          />
        }
        foot={action && <Button size="sm" onClick={action.onClick} disabled={action.disabled}>{action.label}</Button>}
      >
        <List empty="Nothing found">
          {shown.map((it, i) => (
            <ListItem
              key={it.key}
              selected={i === at}
              leading={<Checkbox checked={it.checked} onChange={() => toggle(it)} title={it.label} />}
              title={it.label}
              hint={it.hint}
              trailing={it.mark}
              mono
              onMouseEnter={() => setActive(i)}
              onClick={(e) => !(e.target as HTMLElement).closest("label") && toggle(it)}
            />
          ))}
        </List>
      </Popover>
    </Overlay>
  );
}

/**
 * List popup under a field — the one drop-down list of the combo boxes (FontPicker, ComboBox). Fixed right under `anchor` and
 * left-aligned to it, above it when there's no room below, always inside the window; at least as wide as the field. The rows
 * (ListItems) are the owner's, and so are the keys (`listKey`); the highlighted row (`active`) stays in view. Clicks keep the focus
 * where it is (the field, or a search box in `head`); scrolling anything else closes it, since it would be left behind.
 * `height` fixes the height (so it doesn't jump while filtering); without it, it fits the rows up to a maximum
 */
export function PopupList({ anchor, active, onClose, head, foot, empty, height, minWidth = 0, className, children, onKeyDown, onBlur }: {
  anchor: RefObject<HTMLElement | null>;
  active: number;
  onClose: () => void;
  head?: ReactNode;
  foot?: ReactNode;
  empty?: ReactNode;
  height?: number;
  minWidth?: number;
  className?: string;
  children?: ReactNode;
  onKeyDown?: (e: KeyboardEvent<HTMLDivElement>) => void;
  onBlur?: (e: FocusEvent<HTMLDivElement>) => void;
}) {
  const box = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const [at, setAt] = useState<{ left: number; top: number; width: number }>();
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  const rows = Children.count(children);
  // Placed before it's painted, again when the rows change its height
  useLayoutEffect(() => {
    const r = anchor.current!.getBoundingClientRect();
    const width = Math.max(r.width, minWidth);
    setAt({ ...placePopup(r, { width, height: box.current!.offsetHeight }, { width: window.innerWidth, height: window.innerHeight }), width });
  }, [rows]);
  useLayoutEffect(() => {
    const row = list.current?.children[active];
    if (!row) return;
    // By hand: scrollIntoView would also scroll the form under the popup
    const l = list.current!.getBoundingClientRect();
    const r = row.getBoundingClientRect();
    if (r.top < l.top) list.current!.scrollTop -= l.top - r.top;
    else if (r.bottom > l.bottom) list.current!.scrollTop += r.bottom - l.bottom;
  }, [active, rows]);
  useEffect(() => {
    const onScroll = (e: Event) => !box.current?.contains(e.target as Node) && closeRef.current();
    window.addEventListener("scroll", onScroll, true);
    return () => window.removeEventListener("scroll", onScroll, true);
  }, []);
  return (
    <div
      ref={box}
      className={cx("ui-popup-list", className)}
      style={{ ...at, height, maxHeight: height }}
      onKeyDown={onKeyDown}
      onBlur={onBlur}
      onMouseDownCapture={(e) => (e.target as HTMLElement).tagName !== "INPUT" && e.preventDefault()}
    >
      {head && <div className="ui-popup-head">{head}</div>}
      <List listRef={list} empty={empty}>
        {children}
      </List>
      {foot && <div className="ui-popup-foot">{foot}</div>}
    </div>
  );
}

/**
 * Free-text field with suggestions (DataGrip's column type field): typing filters `options` (exact, then prefix, then contains; no
 * popup when nothing matches), ↓ or a click lists them all. ↑↓ PgUp PgDn move, ↩ or ⇥ takes the highlighted one, ⎋ closes the list
 * only (not the dialog), a click picks. Anything typed is kept as it is
 */
export function ComboBox({ value, options, onChange, onKeyDown, onBlur, onClick, ...rest }: Omit<InputHTMLAttributes<HTMLInputElement>, "value" | "onChange"> & { value: string; options: string[]; onChange: (v: string) => void; full?: boolean; grow?: boolean }) {
  const [query, setQuery] = useState<string | null>(null);
  const [active, setActive] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const rows = query === null ? [] : matchOptions(options, query);
  const open = rows.length > 0;
  // What's typed with the best match highlighted, or all of them with the current value highlighted
  const show = (q: string, current = value) => {
    setQuery(q);
    setActive(q ? 0 : Math.max(0, options.indexOf(current)));
  };
  const pick = (v: string) => {
    onChange(v);
    setQuery(null);
  };
  return (
    <>
      <TextInput
        ref={input}
        role="combobox"
        aria-autocomplete="list"
        aria-expanded={open}
        value={value}
        onChange={(e) => (onChange(e.target.value), show(e.target.value, e.target.value))}
        onClick={(e) => (!open && show(""), onClick?.(e))}
        onBlur={(e) => (setQuery(null), onBlur?.(e))}
        onKeyDown={(e) => {
          const k = open ? listKey(e.key, active, rows.length) : e.key === "ArrowDown" ? 0 : null;
          if (open && e.key === "Tab") pick(rows[active]);
          else if (k === null) return onKeyDown?.(e);
          else if (!open) show("");
          else if (k === "pick") pick(rows[active]);
          else if (k === "close") setQuery(null);
          else setActive(k);
          // Tab moves on to the next field; the rest are the list's, not the dialog's
          if (e.key !== "Tab") e.preventDefault();
        }}
        {...rest}
      />
      {open && (
        <PopupList anchor={input} active={active} minWidth={160} onClose={() => setQuery(null)}>
          {rows.map((o, i) => (
            <ListItem key={o} title={o} selected={i === active} onMouseEnter={() => setActive(i)} onClick={() => pick(o)} />
          ))}
        </PopupList>
      )}
    </>
  );
}

/** Detail list (statement · row count in confirm boxes, query · pid in sessions …) */
export function DetailList({ items }: { items: { text: ReactNode; value?: ReactNode; tone?: "danger" | "warn"; note?: ReactNode; lead?: ReactNode }[] }) {
  return (
    <div className="ui-detail-list">
      {items.map((d, i) => (
        <DetailRow key={i} value={d.value} tone={d.tone} note={d.note} lead={d.lead}>
          {d.text}
        </DetailRow>
      ))}
    </div>
  );
}

// ───────── Table (small tables: previews · mappings · value lists) ─────────
/** Table for small data. Large results use ResultGrid (cell pieces in ui/grid) */
export function Table({ children, className }: { children: ReactNode; className?: string }) {
  return <table className={cx("ui-table", className)}>{children}</table>;
}
export const Th = ({ children, num, className, ...rest }: TdHTMLAttributes<HTMLTableCellElement> & { num?: boolean }) => (
  <th className={cx(num && "num", className)} {...rest}>
    {children}
  </th>
);
export const Td = ({ children, num, mono, muted, className, ...rest }: TdHTMLAttributes<HTMLTableCellElement> & { num?: boolean; mono?: boolean; muted?: boolean }) => (
  <td className={cx(num && "num", mono && "mono", muted && "muted", className)} {...rest}>
    {children}
  </td>
);

// ───────── Menu ─────────
export type MenuEntry =
  /** id: the keymap command it runs (lib/shortcuts.ts), so its key runs it from the keyboard too */
  /** title: tooltip (why a disabled entry is greyed out) */
  | { label: string; action: () => void; shortcut?: string; danger?: boolean; disabled?: boolean; id?: string; title?: string }
  | { separator: true }
  /** Non-clickable description line */
  | { heading: string }
  | { label: string; submenu: MenuEntry[] };

/** Whether the last input was a key: a menu opened from the keyboard focuses its first item, one opened by the pointer none */
let lastInputKey = false;
if (typeof window !== "undefined") {
  window.addEventListener("keydown", () => (lastInputKey = true), true);
  window.addEventListener("pointerdown", () => (lastInputKey = false), true);
}

/** The stops the keys reach in one menu (or submenu): its enabled items, and the footer when it has something to focus */
const menuStops = (menu: Element) =>
  [...menu.children].filter((el): el is HTMLElement => el.matches('[role="menuitem"]:not([aria-disabled="true"])') || (el.matches(".ui-menu-footer") && !!stopTarget(el as HTMLElement)));
/** What gets the focus at a stop: the item, or in the footer its picked swatch (else its first control) */
const stopTarget = (stop: HTMLElement) => (stop.matches('[role="menuitem"]') ? stop : stop.querySelector<HTMLElement>("input:checked") ?? stop.querySelector<HTMLElement>("input, button, [tabindex]"));

/**
 * Menu (right-click · ▾ dropdown). Closes on outside click · ⎋ · window blur. Submenus open on hover, → or ↩.
 * Keys (DataGrip, macOS): ↑↓ round the items past separators and disabled ones, Home End, ↩ or Space runs, → opens a submenu and
 * ← closes it, a letter jumps to the next item starting with it; ⎋ closes an open submenu (back to its item), else the menu and
 * gives the focus back. The footer is one stop whose own
 * keys (the swatches' ←→, Space, ↩) are left to it.
 * at = screen coordinates (right-click) — otherwise a dropdown relative to the parent. footer = appended at the bottom (color picker etc.)
 */
export function Menu({ items, onClose, at, footer }: { items: MenuEntry[]; onClose: () => void; at?: { x: number; y: number }; footer?: ReactNode }) {
  const [sub, setSub] = useState<number | null>(null);
  const ref = useRef<HTMLDivElement>(null);
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  // Where the focus was, to give it back (read on the first render: StrictMode runs the effects twice, the second time from the menu)
  const [back] = useState(() => document.activeElement as HTMLElement | null);
  useLayoutEffect(() => {
    const el = ref.current;
    // Closed with the focus in it (⎋, an item or swatch picked, a click outside): the focus goes back, not to the page
    return () => {
      if (el?.contains(document.activeElement)) back?.focus();
    };
  }, []);
  useEffect(() => {
    const first = ref.current && menuStops(ref.current)[0];
    if (lastInputKey && first) stopTarget(first)?.focus();
    const onDown = (e: globalThis.MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) closeRef.current();
    };
    const onKey = (e: globalThis.KeyboardEvent) => {
      const root = ref.current;
      if (!root) return;
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        // DataGrip: an open submenu closes first, the focus back on its item; then the menu
        const open = root.querySelector(".ui-menu.sub");
        if (open) {
          setSub(null);
          (open.parentElement as HTMLElement | null)?.focus();
        } else closeRef.current();
        return;
      }
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      const a = document.activeElement as HTMLElement | null;
      // The menu (or open submenu) the focus is in; the root while the pointer opened it and nothing has the focus yet
      const level = (a && root.contains(a) && a.closest(".ui-menu")) || root;
      const stops = menuStops(level);
      const cur = stops.findIndex((s) => s.contains(a));
      const item = stops[cur]?.matches('[role="menuitem"]') ? stops[cur] : null;
      // The footer keeps its own keys but ↑↓ Home End
      if (cur >= 0 && !item && !["ArrowDown", "ArrowUp", "Home", "End"].includes(e.key)) return;
      const next = menuKey(e.key, cur, stops.map((s) => (s.matches('[role="menuitem"]') ? s.querySelector(".ui-menu-label")?.textContent ?? "" : null)));
      if (next !== null) {
        // Moving off an item in the root closes its submenu
        if (level === root) setSub(null);
        stopTarget(stops[next])?.focus();
      } else if (item && (e.key === "Enter" || e.key === " " || (e.key === "ArrowRight" && item.hasAttribute("aria-haspopup")))) {
        // An item with a submenu opens it (its click) and its first item takes the focus; any other item runs
        flushSync(() => item.click());
        const subMenu = item.querySelector(":scope > .ui-menu");
        const firstStop = subMenu && menuStops(subMenu)[0];
        if (firstStop) stopTarget(firstStop)?.focus();
      } else if (e.key === "ArrowLeft" && level !== root) {
        // Back to the submenu's item
        setSub(null);
        level.parentElement?.focus();
      } else if (!["Enter", " ", "ArrowRight", "ArrowLeft"].includes(e.key) && e.key.length !== 1) return;
      // Handled, or a key that mustn't reach what is behind the menu (a letter would start the tree's speed search)
      e.preventDefault();
      e.stopPropagation();
    };
    const onBlur = () => closeRef.current();
    // The keys at once (the key that opened the menu has passed the window already); the pointer on the next tick, so the click that
    // opened the menu isn't treated as an "outside click" right away
    window.addEventListener("keydown", onKey, true);
    const t = setTimeout(() => {
      window.addEventListener("mousedown", onDown, true);
      window.addEventListener("blur", onBlur);
    });
    return () => {
      clearTimeout(t);
      window.removeEventListener("mousedown", onDown, true);
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("blur", onBlur);
    };
  }, []);
  // Keep it on screen
  const style = at ? { left: Math.min(at.x, window.innerWidth - 260), top: Math.max(4, Math.min(at.y, window.innerHeight - 24 * items.length - 40)) } : undefined;
  // The focus goes back first, so what the item opens can take it
  const run = (fn: () => void) => {
    if (ref.current?.contains(document.activeElement)) back?.focus();
    fn();
    onClose();
  };
  return (
    <div className={cx("ui-menu", !at && "dropdown")} ref={ref} style={style} role="menu" onMouseDown={(e) => e.stopPropagation()}>
      {items.map((it, i) =>
        "separator" in it ? (
          <MenuSeparator key={i} />
        ) : "heading" in it ? (
          <MenuLabel key={i}>{it.heading}</MenuLabel>
        ) : "submenu" in it ? (
          <MenuItem key={i} label={it.label} hasSubmenu onMouseEnter={() => setSub(i)} onClick={() => setSub(i)}>
            {sub === i && (
              <SubMenu>
                {it.submenu.map((s, j) => ("separator" in s ? <MenuSeparator key={j} /> : "heading" in s ? <MenuLabel key={j}>{s.heading}</MenuLabel> : "action" in s ? <MenuItem key={j} label={s.label} shortcut={s.shortcut} danger={s.danger} disabled={s.disabled} title={s.title} onClick={() => run(s.action)} /> : null))}
              </SubMenu>
            )}
          </MenuItem>
        ) : (
          <MenuItem key={i} label={it.label} shortcut={it.shortcut} danger={it.danger} disabled={it.disabled} title={it.title} onMouseEnter={() => setSub(null)} onClick={() => run(it.action)} />
        ),
      )}
      {footer && (
        <>
          <MenuSeparator />
          <div className="ui-menu-footer">{footer}</div>
        </>
      )}
    </div>
  );
}

/** A submenu beside its item, placed on the screen (fixed): a dropdown inside a panel that clips (the explorer's ⋮) doesn't cut it off.
 *  Opens to the left when there's no room on the right, and stays above the bottom edge. Its size follows its items, so it is
 *  placed again when they change */
function SubMenu({ children }: { children: ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const el = ref.current;
    const item = el?.parentElement;
    if (!el || !item) return;
    const r = item.getBoundingClientRect();
    const left = r.right + el.offsetWidth > window.innerWidth ? r.left - el.offsetWidth : r.right;
    const top = Math.max(4, Math.min(r.top - 5, window.innerHeight - el.offsetHeight - 4));
    Object.assign(el.style, { position: "fixed", left: `${left}px`, top: `${top}px` });
    // Placed again whenever its items change (a list read again while it is open)
  }, [children]);
  return (
    <div ref={ref} className="ui-menu sub" role="menu">
      {children}
    </div>
  );
}

// ───────── Form grid ─────────
/**
 * Form alternating label · field (long settings windows). Children in <label>Label</label><field/> order; full-width rows use <FormSection>.
 * For a row without a label, put an empty <span /> first
 */
export function FormGrid({ children, labelWidth = 120, className }: { children: ReactNode; labelWidth?: number; className?: string }) {
  return (
    <div className={cx("ui-form-grid", className)} style={{ ["--ui-form-label" as string]: `${labelWidth}px` }}>
      {children}
    </div>
  );
}

// ───────── confirm() — in-app confirm box ─────────
export interface ConfirmOptions {
  title?: string;
  message: ReactNode;
  /** Statement · target and the value next to it (e.g. rows to change). checkable: a checkbox (checked) to leave the row out (confirmPick) */
  detail?: { text: string; value?: string; tone?: "danger" | "warn"; note?: string; checkable?: boolean }[];
  okLabel?: string;
  /** null = no Cancel button (a notice to acknowledge) */
  cancelLabel?: string | null;
  danger?: boolean;
}
/** confirmPick: the OK label for the number of checked rows ("Import 3"); OK is disabled at 0 */
type PickOptions = ConfirmOptions & { pickLabel: (n: number) => string };
type ConfirmReq = ConfirmOptions & { pickLabel?: (n: number) => string; altLabel?: string; resolve: (ok: boolean | "alt", checked: boolean[]) => void };
let showConfirm: ((r: ConfirmReq) => void) | null = null;

/** Show a confirm box and wait for the answer. Without a ConfirmHost (tests), the browser confirm */
export function confirm(o: ConfirmOptions): Promise<boolean> {
  return new Promise((resolve) => {
    if (showConfirm) showConfirm({ ...o, resolve: (ok) => resolve(ok === true) });
    else resolve(window.confirm(typeof o.message === "string" ? o.message : o.title ?? "") as unknown as boolean);
  });
}

/** The confirm with a checkbox on each checkable detail row (all checked): which rows stay checked (by detail index), null if cancelled */
export function confirmPick(o: PickOptions): Promise<boolean[] | null> {
  return new Promise((resolve) => {
    const all = (o.detail ?? []).map((d) => !!d.checkable);
    if (showConfirm) showConfirm({ ...o, resolve: (ok, checked) => resolve(ok ? checked : null) });
    else resolve(window.confirm(typeof o.message === "string" ? o.message : o.title ?? "") ? all : null);
  });
}

/** A confirm with a third answer, destructive, between Cancel and OK (Pending changes: Cancel · Discard · Submit): "ok", "alt", or null
 *  if cancelled. Cancel has the focus, so Enter changes nothing. Without a ConfirmHost (tests), the browser confirm answers "alt" */
export function choose(o: ConfirmOptions & { altLabel: string }): Promise<"ok" | "alt" | null> {
  return new Promise((resolve) => {
    if (showConfirm) showConfirm({ ...o, resolve: (a) => resolve(a === "alt" ? "alt" : a ? "ok" : null) });
    else resolve(window.confirm(typeof o.message === "string" ? o.message : o.title ?? "") ? "alt" : null);
  });
}

/** Place one in App */
export function ConfirmHost() {
  const [queue, setQueue] = useState<ConfirmReq[]>([]);
  const okRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    showConfirm = (r) => setQueue((q) => [...q, r]);
    return () => {
      showConfirm = null;
    };
  }, []);
  const req = queue[0];
  // confirmPick: the checked rows (checkable ones start checked)
  const [checked, setChecked] = useState<boolean[]>([]);
  useEffect(() => {
    setChecked((req?.detail ?? []).map((d) => !!d.checkable));
    // Focus Cancel for dangerous confirms and those with a destructive third answer, OK otherwise (so it's clear what Enter presses)
    if (req && !req.danger && !req.altLabel) okRef.current?.focus();
  }, [req]);
  if (!req) return null;
  const done = (ok: boolean | "alt") => {
    setQueue((q) => q.slice(1));
    req.resolve(ok, checked);
  };
  const picking = !!req.pickLabel;
  const n = checked.filter(Boolean).length;
  const detail = (req.detail ?? []).map((d, i) => ({
    ...d,
    lead: picking ? d.checkable ? <Checkbox checked={!!checked[i]} title="Leave it out by unchecking" onChange={(v) => setChecked((c) => c.map((x, j) => (j === i ? v : x)))} /> : <span /> : undefined,
  }));
  return (
    <Modal
      title={req.title ?? "Qurry"}
      size={req.detail?.length ? "lg" : "sm"}
      layer="dialog"
      tone={req.danger ? "danger" : undefined}
      onClose={() => done(false)}
      footer={
        <>
          {req.cancelLabel !== null && (
            <Button autoFocus={req.danger || !!req.altLabel} onClick={() => done(false)}>
              {req.cancelLabel ?? "Cancel"}
            </Button>
          )}
          {req.altLabel && (
            <Button variant="danger" onClick={() => done("alt")}>
              {req.altLabel}
            </Button>
          )}
          <Button ref={okRef} variant={req.danger ? "danger" : "primary"} disabled={picking && n === 0} onClick={() => done(true)}>
            {req.pickLabel ? req.pickLabel(n) : req.okLabel ?? "OK"}
          </Button>
        </>
      }
    >
      <div className="ui-confirm-message">{req.message}</div>
      {detail.length > 0 && <DetailList items={detail} />}
    </Modal>
  );
}

// ───────── Tab strip ─────────
/**
 * Tab strip (editor · results): overflows without a scrollbar. The (vertical) wheel also scrolls sideways, and it scrolls to show the active tab when it changes.
 * On overflow, ▾ at the right end — a list of all tabs (DataGrip's Show Hidden Tabs). Drag-and-drop events are passed through as is
 */
export function TabStrip({ children, activeKey, overflow, className, ...rest }: HTMLAttributes<HTMLDivElement> & { activeKey?: string | null; overflow?: { key: string; label: string; active?: boolean; onSelect: () => void }[] }) {
  const ref = useRef<HTMLDivElement>(null);
  const [over, setOver] = useState(false);
  const [menu, setMenu] = useState(false);
  // Whether it overflows (whether to show ▾)
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const check = () => setOver(el.scrollWidth > el.clientWidth + 1);
    check();
    const ro = new ResizeObserver(check);
    ro.observe(el);
    return () => ro.disconnect();
  });
  // Keep the active tab visible
  useEffect(() => {
    ref.current?.querySelector<HTMLElement>(".active")?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [activeKey]);
  return (
    <div className={cx("ui-tab-strip", className)} {...rest}>
      <div
        className="ui-tab-strip-scroll"
        ref={ref}
        role="tablist"
        onWheel={(e) => {
          // Trackpad horizontal scrolling as is; the (vertical) mouse wheel scrolls sideways
          if (ref.current && Math.abs(e.deltaY) > Math.abs(e.deltaX)) ref.current.scrollLeft += e.deltaY;
        }}
      >
        {children}
      </div>
      {over && overflow && (
        <span className="ui-tab-strip-more">
          <IconButton size="sm" title="Show All Tabs" onMouseDown={(e) => e.stopPropagation()} onClick={() => setMenu((m) => !m)}>
            ▾
          </IconButton>
          {menu && <Menu onClose={() => setMenu(false)} items={overflow.map((t) => ({ label: (t.active ? "● " : "　") + t.label, action: t.onSelect }))} />}
        </span>
      )}
    </div>
  );
}
