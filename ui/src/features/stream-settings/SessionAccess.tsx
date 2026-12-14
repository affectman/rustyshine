import { useState } from "react";
import type { PageProps, SessionAccess } from "../../entities/host/model";
import { tr } from "../../shared/i18n";
import { Field, SaveForm } from "../../shared/ui/forms";

export const accessLabels = {
  title: "stream.windows_session_permissions",
  standard: "stream.standard_user",
  administrator: "stream.administrator",
} as const;

export function SessionAccessSettings({ state, post }: PageProps) {
  const [draft, setDraft] = useState<SessionAccess>();
  const saved = state.session_access;
  const mode = draft ?? saved;
  return (
    <section>
      <h3>{tr(accessLabels.title)}</h3>
      {!saved ? (
        <p className="hint">{tr("stream.run_rustyshine_as_windows_service_to")}</p>
      ) : state.admin?.remote ? (
        <p>{tr(accessLabels[saved])}. {tr("stream.to_change_permissions_open_panel_from")}</p>
      ) : (
        <SaveForm submit={async () => {
          if (mode === saved) return true;
          const ok = await post("/settings/session-access", { mode });
          if (ok) setDraft(undefined);
          return ok;
        }}>
          <Field title="common.remote_input_mode" hint="stream.windows_asks_for_administrator_approval_on">
            <select value={mode} onChange={(e) => setDraft(e.target.value as SessionAccess)}>
              <option value="standard">{tr(accessLabels.standard)}</option>
              <option value="administrator">{tr(accessLabels.administrator)}</option>
            </select>
          </Field>
          <p className="hint">{tr(mode === "administrator"
            ? "stream.starting_with_next_connection_paired_devices"
            : "stream.mouse_and_keyboard_control_standard_windows")}</p>
        </SaveForm>
      )}
    </section>
  );
}
