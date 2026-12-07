import { useState } from "react";
import type { PageProps, SessionAccess } from "../../entities/host/model";
import { tr } from "../../shared/i18n";
import { Field, SaveForm } from "../../shared/ui/forms";

export const accessLabels = {
  title: "Права сеансов Windows",
  standard: "Обычный пользователь",
  administrator: "Администратор",
};

export function SessionAccessSettings({ state, post }: PageProps) {
  const [draft, setDraft] = useState<SessionAccess>();
  const saved = state.session_access;
  const mode = draft ?? saved;
  return (
    <section>
      <h3>{tr(accessLabels.title)}</h3>
      {!saved ? (
        <p className="hint">{tr("Выбор прав доступен при запуске Rustyshine как службы Windows.")}</p>
      ) : state.admin?.remote ? (
        <p>{tr(accessLabels[saved])}. {tr("Чтобы изменить права, откройте панель из трея Windows.")}</p>
      ) : (
        <SaveForm submit={async () => {
          if (mode === saved) return true;
          const ok = await post("/settings/session-access", { mode });
          if (ok) setDraft(undefined);
          return ok;
        }}>
          <Field title="Режим удалённого ввода" hint="При смене режима Windows запросит подтверждение администратора на ПК.">
            <select value={mode} onChange={(e) => setDraft(e.target.value as SessionAccess)}>
              <option value="standard">{tr(accessLabels.standard)}</option>
              <option value="administrator">{tr(accessLabels.administrator)}</option>
            </select>
          </Field>
          <p className="hint">{tr(mode === "administrator"
            ? "Со следующего подключения сопряжённые устройства смогут управлять окнами администратора мышью и клавиатурой."
            : "Мышь и клавиатура управляют обычными окнами. При возврате в этот режим повышенные права отзываются сразу.")}</p>
        </SaveForm>
      )}
    </section>
  );
}
