import type { PageProps } from "../../entities/host/model";
import { tr } from "../../shared/i18n";
import { Field, Options } from "../../shared/ui/forms";
import { confirmSheet } from "../../shared/ui/Sheet";

/** Host display and audio. These choices save as soon as they change. */
export function DisplaySettings({ state, post }: PageProps) {
  const c = state.capabilities;
  const layout = c.match_mode || c.virtual_display !== null;
  return (
    <section className="display-settings">
      <h3>{tr("Экран и звук")}</h3>
      <p className="hint">{tr("Сохраняется сразу. Действует со следующего подключения.")}</p>
      <div className="group-fields">
        <Field title="Физический монитор" hint="Экран компьютера, который видят устройства без своего выбора.">
          <select
            id="display"
            value={state.settings.display}
            onChange={(e) => void post("/settings/display", { display: e.target.value })}
          >
            <Options
              items={c.displays}
              selected={state.settings.display}
              empty={c.os === "Linux" ? "Выбор через портал" : "Основной экран"}
            />
          </select>
        </Field>
        {c.os === "Linux" && (
          <button onClick={() => void post("/authorize-display", {})}>
            {tr("Выбрать экран в GNOME")}
          </button>
        )}
        {state.screen && (
          <p className="hint">
            {tr("Экран сессии")} · {state.screen}
          </p>
        )}
        <Field title="Источник звука">
          <select
            id="audio"
            disabled={!c.audio_outputs.length && !state.settings.audio_output}
            value={state.settings.audio_output}
            onChange={(e) => void post("/settings/audio", { audio_output: e.target.value })}
          >
            <Options
              items={c.audio_outputs}
              selected={state.settings.audio_output}
              empty={c.default_audio ? tr("Системный · ") + c.default_audio : "Системный"}
            />
          </select>
        </Field>
        <div className="actions">
          {layout && (
            <button
              className="secondary"
              onClick={async () => {
                if (
                  !state.screen ||
                  (await confirmSheet({
                    title: tr("Завершить трансляцию и восстановить раскладку экранов?"),
                    action: tr("Восстановить"),
                  }))
                )
                  void post("/restore", {});
              }}
            >
              {tr("Восстановить мои экраны")}
            </button>
          )}
          {layout && (
            <button
              className="action destructive"
              onClick={async () => {
                if (
                  await confirmSheet({
                    title: tr("Архивировать журнал экранов и не восстанавливать эту раскладку?"),
                    body: tr("Используйте, если Rustyshine пытается вернуть раскладку, которой больше нет."),
                    action: tr("Сбросить журнал экранов"),
                    danger: true,
                  })
                )
                  void post("/discard-display-journal", {});
              }}
            >
              {tr("Сбросить журнал экранов")}
            </button>
          )}
          {(state.settings.audio_output || state.settings.display) && (
            <button className="action" onClick={() => void post("/settings/outputs/reset", {})}>
              {tr("Сбросить раздел")}
            </button>
          )}
        </div>
      </div>
    </section>
  );
}
