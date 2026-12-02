/**
 * An error, everywhere one is shown (#240, DataGrip's way): one line — the server's message with its SQLSTATE in brackets, or
 * Qurry's first sentence — then Details… (a popover with the whole text and Copy) and the actions that go on (Run again, Retry,
 * Allow unencrypted …), which stay beside the line. The parts come from the shared rule (qurry_shared::error_text, lib/errorText.ts)
 */
import { ReactNode, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Button } from "./atoms";
import { cx } from "./cx";
import { placePopup } from "./popup";

/** An error's parts (qurry_shared::error_text::ErrorView) */
export interface ErrorParts {
  summary: string;
  /** What to do, after the summary while it fits (dimmer) */
  action?: string | null;
  head?: string | null;
  explanation?: string | null;
  server?: string | null;
  fields: [string, string][];
  statement?: string | null;
  /** What Copy copies */
  details: string;
}

/** Details' content: Qurry's words, the server's message with Detail / Hint / Where / Position, the statement */
function ErrorDetailsBody({ view }: { view: ErrorParts }) {
  return (
    <div className="ui-err-body">
      {view.head && <p className="ui-err-head">{view.head}</p>}
      {view.explanation && <p className="ui-err-words">{view.explanation}</p>}
      {view.server && (
        <div className="ui-err-server">
          <div className="ui-err-server-msg">{view.server}</div>
          {view.fields.map(([k, v]) => (
            <div key={k} className="ui-err-field">
              <span className="ui-err-key">{k}:</span> {v}
            </div>
          ))}
        </div>
      )}
      {view.statement && (
        <>
          <div className="ui-err-label">Statement</div>
          <pre className="ui-err-sql">{view.statement}</pre>
        </>
      )}
    </div>
  );
}

function CopyButton({ text }: { text: string }) {
  const [done, setDone] = useState(false);
  return (
    <Button size="sm" title="Copy the whole error" onClick={() => navigator.clipboard?.writeText(text).then(() => setDone(true), () => {})}>
      {done ? "Copied" : "Copy"}
    </Button>
  );
}

/**
 * look: `bar` under a grid or above it (a line above it), `line` in a log or a tree (no box; the actions go under the line when it
 * doesn't fit beside them), `block` in a dialog or a toast (a box). The line ends in … when narrow, the whole line in its tooltip.
 * Details… opens a popover under it (above near the window's bottom); ⎋ or a click outside closes it and focus goes back
 */
export function ErrorLine({ view, actions, look = "block", open: initial, className }: { view: ErrorParts; actions?: ReactNode; look?: "bar" | "line" | "block"; open?: boolean; className?: string }) {
  const [open, setOpen] = useState(!!initial);
  const [at, setAt] = useState<{ left: number; top: number } | null>(null);
  const btn = useRef<HTMLButtonElement>(null);
  const pop = useRef<HTMLDivElement>(null);
  const id = useId();
  // Details only when they say more than the line
  const more = view.details.trim() !== view.summary.trim();
  useLayoutEffect(() => {
    if (!open || !btn.current || !pop.current) return setAt(null);
    setAt(placePopup(btn.current.getBoundingClientRect(), pop.current.getBoundingClientRect(), { width: window.innerWidth, height: window.innerHeight }));
  }, [open]);
  useEffect(() => {
    if (!open) return;
    const outside = (e: Event) => !pop.current?.contains(e.target as Node) && !btn.current?.contains(e.target as Node);
    const down = (e: MouseEvent) => outside(e) && setOpen(false);
    const key = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      e.stopPropagation();
      setOpen(false);
      btn.current?.focus();
    };
    window.addEventListener("mousedown", down, true);
    window.addEventListener("keydown", key, true);
    return () => {
      window.removeEventListener("mousedown", down, true);
      window.removeEventListener("keydown", key, true);
    };
  }, [open]);
  return (
    <div className={cx("ui-err", `ui-err-${look}`, className)} role="alert">
      <div className="ui-err-row">
        <span className="ui-err-msg">
          <span className="ui-err-icon" aria-hidden>
            ✕
          </span>
          <span className="ui-err-text" title={view.action ? `${view.summary}. ${view.action}` : view.summary}>
            {view.summary}
            {view.action && (
              <>
                .<span className="ui-err-action"> {view.action}</span>
              </>
            )}
          </span>
        </span>
        {(more || actions) && (
          <span className="ui-err-acts">
            {more && (
              <Button ref={btn} size="sm" variant="ghost" className="ui-err-details" aria-expanded={open} aria-controls={open ? id : undefined} onClick={() => setOpen((o) => !o)}>
                Details…
              </Button>
            )}
            {actions}
          </span>
        )}
      </div>
      {open &&
        createPortal(
          <div ref={pop} id={id} role="region" aria-label="Error Details" className="ui-menu ui-err-pop" style={at ?? { left: 0, top: 0, visibility: "hidden" }}>
            <div className="ui-err-pop-head">
              <span className="ui-err-pop-title">Error Details</span>
              <CopyButton text={view.details} />
            </div>
            <div className="ui-err-pop-body">
              <ErrorDetailsBody view={view} />
            </div>
          </div>,
          document.body,
        )}
    </div>
  );
}
