import { useState, type FormEvent, type ReactNode } from "react";
import { tr, type MessageId } from "../i18n";
type Option = { id: string; name: string };
/** A label above its control, a grey hint below, as Rustylight's FormRow. */
export function Field({
  title,
  hint,
  error,
  children,
}: {
  title: MessageId;
  hint?: MessageId;
  error?: string;
  children: ReactNode;
}) {
  return (
    <label className="field">
      <span className="field-title">{tr(title)}</span>
      {children}
      {hint && <small className="hint">{tr(hint)}</small>}
      {error && <small className="field-error" role="alert">{error}</small>}
    </label>
  );
}
/** A checkbox drawn as the client's toggle; the whole row is the target. */
export function Check({
  label,
  hint,
  ...props
}: { label: MessageId; hint?: MessageId } & React.InputHTMLAttributes<HTMLInputElement>) {
  return (
    <label className="check">
      <input type="checkbox" {...props} />
      <span className="check-text">
        {tr(label)}
        {hint && <small className="hint">{tr(hint)}</small>}
      </span>
    </label>
  );
}
/** A choice that is not there now, as its id tells it: the model of a monitor that is off,
 * `\\\\?\\DISPLAY#DELA0B1#5&1a2b3c&0&UID4352#{…}` reads "DELA0B1". */
function savedName(id: string) {
  return /^\\\\\?\\DISPLAY#([^#]+)#/.exec(id)?.[1] ?? id;
}
export function Options({
  items,
  selected,
  empty,
}: {
  items: Option[];
  selected: string;
  empty: string;
}) {
  return (
    <>
      <option value="">{empty}</option>
      {items.map((d) => (
        <option key={d.id} value={d.id}>
          {d.name}
        </option>
      ))}
      {selected && !items.some((d) => d.id === selected) && (
        <option value={selected}>
          {savedName(selected)} · {tr("common.unavailable")}
        </option>
      )}
    </>
  );
}
export function SaveForm({
  submit,
  children,
  label = "common.save",
  reset,
  edit,
  reload,
}: {
  submit: (data: FormData, reject: (message: string) => void) => Promise<boolean>;
  children: ReactNode | ((change: () => void) => ReactNode);
  label?: MessageId;
  reset?: () => void;
  edit?: () => void;
  reload?: () => void;
}) {
  const [status, setStatus] = useState<"idle" | "busy" | "saved" | "dirty">(
    "idle",
  );
  const [error, setError] = useState("");
  function change() {
    setError("");
    setStatus("dirty");
    edit?.();
  }
  async function save(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (status === "busy") return;
    const data = new FormData(event.currentTarget);
    setError("");
    edit?.();
    setStatus("busy");
    let saved = false;
    try {
      saved = await submit(data, setError);
    } finally {
      setStatus(saved ? "saved" : "dirty");
    }
  }
  return (
    <form
      className="save-form"
      data-status={status}
      onSubmit={save}
      aria-busy={status === "busy"}
      onChange={change}
    >
      <fieldset disabled={status === "busy"}>
        {typeof children === "function" ? children(change) : children}
      </fieldset>
      {error && <p className="form-error" role="alert">{error}</p>}
      <div className="actions">
        <button className="primary" disabled={status === "busy"}>
          {tr(label)}
        </button>
        {reset && (
          <button
            type="button"
            className="action"
            disabled={status === "busy"}
            onClick={() => {
              reset();
              change();
            }}
          >
            {tr("common.reset_section")}
          </button>
        )}
        {reload && (
          <button type="button" className="action" disabled={status === "busy"} onClick={reload}>
            {tr("common.load_saved_version")}
          </button>
        )}
        <output>
          {status === "saved"
            ? tr("common.saved")
            : status === "dirty"
              ? tr("common.save_your_changes")
              : ""}
        </output>
      </div>
    </form>
  );
}
export const str = (data: FormData, key: string) => String(data.get(key) ?? "");
