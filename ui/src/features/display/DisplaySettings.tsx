import type { PageProps } from "../../entities/host/model";
import { diagnostic, tr } from "../../shared/i18n";
import { Field, Options } from "../../shared/ui/forms";
import { confirmSheet } from "../../shared/ui/Sheet";

/** Host display and audio. These choices save as soon as they change. */
export function DisplaySettings({ state, post }: PageProps) {
  const c = state.capabilities;
  const layout = c.match_mode || c.virtual_display !== null;
  return (
    <section className="display-settings">
      <h3>{tr("common.display_and_audio")}</h3>
      <p className="hint">{tr("display.saves_at_once_applies_from_next")}</p>
      <div className="group-fields">
        <Field title="common.physical_monitor" hint="display.computers_display_that_devices_see_unless">
          <select
            id="display"
            value={state.settings.display}
            onChange={(e) => void post("/settings/display", { display: e.target.value })}
          >
            <Options
              items={c.displays}
              selected={state.settings.display}
              empty={tr(c.os === "Linux" ? "display.choose_in_portal" : "display.primary_display")}
            />
          </select>
        </Field>
        {c.os === "Linux" && (
          <button onClick={() => void post("/authorize-display", {})}>
            {tr("display.choose_display_in_gnome")}
          </button>
        )}
        {state.screen && (
          <p className="hint">
            {tr("display.session_display")} · {diagnostic(state.screen)}
          </p>
        )}
        <Field title="common.audio_source">
          <select
            id="audio"
            disabled={!c.audio_outputs.length && !state.settings.audio_output}
            value={state.settings.audio_output}
            onChange={(e) => void post("/settings/audio", { audio_output: e.target.value })}
          >
            <Options
              items={c.audio_outputs}
              selected={state.settings.audio_output}
              empty={c.default_audio ? tr("display.system") + c.default_audio : tr("common.system_default")}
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
                    title: tr("display.end_stream_and_restore_display_layout"),
                    action: tr("common.restore"),
                  }))
                )
                  void post("/restore", {});
              }}
            >
              {tr("common.restore_my_displays")}
            </button>
          )}
          {layout && (
            <button
              className="action destructive"
              onClick={async () => {
                if (
                  await confirmSheet({
                    title: tr("display.archive_display_journal_and_leave_this"),
                    body: tr("display.use_this_when_rustyshine_keeps_restoring"),
                    action: tr("common.reset_display_journal"),
                    danger: true,
                  })
                )
                  void post("/discard-display-journal", {});
              }}
            >
              {tr("common.reset_display_journal")}
            </button>
          )}
          {(state.settings.audio_output || state.settings.display) && (
            <button className="action" onClick={() => void post("/settings/outputs/reset", {})}>
              {tr("common.reset_section")}
            </button>
          )}
        </div>
      </div>
    </section>
  );
}
