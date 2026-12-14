import type { PageProps } from "../../entities/host/model";
import { tr } from "../../shared/i18n";
import { Check } from "../../shared/ui/forms";

export const startupNames = [
  "startup.startup",
  "startup.start_rustyshine_with_windows",
  "startup.task_manager",
] as const;

/** The daily look for a newer release: a request to GitHub without data of this computer. */
export function UpdateSettings({ state, post }: PageProps) {
  return (
    <section id="updates">
      <h3>{tr("common.updates")}</h3>
      <Check
        id="update-check"
        label="common.check_once_day_whether_new_version"
        checked={!state.settings.no_update_check}
        onChange={(e) => void post("/settings/updates", { check: e.target.checked })}
      />
      <p className="hint">
        {tr(
          "startup.rustyshine_asks_github_which_release_is",
        )}
      </p>
    </section>
  );
}

/** The startup entry of the installed host: the same switch as in Task Manager. */
export function StartupSettings({ state, post }: PageProps) {
  const enabled = state.autostart;
  if (enabled === undefined) return <UpdateSettings state={state} post={post} />;
  return (
    <>
    <UpdateSettings state={state} post={post} />
    <section id="startup">
      <h3>{tr("startup.startup")}</h3>
      <Check
        id="autostart"
        label="startup.start_rustyshine_with_windows"
        checked={enabled}
        onChange={(e) => void post("/settings/autostart", { enabled: e.target.checked })}
      />
      <p className="hint">
        {tr(
          enabled
            ? "startup.moonlight_can_connect_as_soon_as"
            : "startup.after_restart_rustyshine_does_not_start",
        )}
      </p>
      <p className="hint">
        {tr(
          "startup.same_switch_is_in_task_manager",
        )}
      </p>
    </section>
    </>
  );
}
