import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { tr } from "../i18n";

/** Rustylight's sheet: a centred panel over the dimmed page, on a native modal dialog. */
export function Sheet({
  open,
  onClose,
  title,
  danger,
  wide,
  children,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  danger?: boolean;
  wide?: boolean;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const id = useId();
  useEffect(() => {
    const dialog = ref.current;
    if (!dialog) return;
    if (open && !dialog.open) dialog.showModal();
    if (!open && dialog.open) dialog.close();
  }, [open]);
  return (
    <dialog
      ref={ref}
      className={"sheet" + (danger ? " danger" : "") + (wide ? " wide" : "")}
      aria-labelledby={id}
      onClose={onClose}
      onClick={(event) => {
        // A click on the backdrop lands on the dialog element itself.
        if (event.target === event.currentTarget) onClose();
      }}
    >
      {open && (
        <div className="sheet-body">
          <h2 id={id} className="sheet-title">
            {title}
          </h2>
          {children}
        </div>
      )}
    </dialog>
  );
}

type Question = {
  title: string;
  body?: string;
  action: string;
  danger?: boolean;
  resolve: (ok: boolean) => void;
};
let ask: ((question: Question) => void) | null = null;

/** A confirmation in the client's sheet instead of the browser's confirm(). */
export function confirmSheet(question: Omit<Question, "resolve">): Promise<boolean> {
  return new Promise((resolve) => {
    if (ask) ask({ ...question, resolve });
    else resolve(window.confirm(question.title));
  });
}

export function ConfirmHost() {
  const [question, setQuestion] = useState<Question | null>(null);
  useEffect(() => {
    ask = (next) =>
      setQuestion((current) => {
        current?.resolve(false);
        return next;
      });
    return () => {
      ask = null;
    };
  }, []);
  const answer = (ok: boolean) => {
    question?.resolve(ok);
    setQuestion(null);
  };
  return (
    <Sheet
      open={question !== null}
      onClose={() => answer(false)}
      title={question?.title ?? ""}
      danger={question?.danger}
    >
      {question?.body && <p className="sheet-text">{question.body}</p>}
      <div className="sheet-actions">
        <button
          type="button"
          className={question?.danger ? "danger-fill" : "primary"}
          autoFocus
          onClick={() => answer(true)}
        >
          {question ? question.action : ""}
        </button>
        <button type="button" onClick={() => answer(false)}>
          {tr("common.cancel_dialog")}
        </button>
      </div>
    </Sheet>
  );
}
