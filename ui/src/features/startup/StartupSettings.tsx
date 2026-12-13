import type { PageProps } from "../../entities/host/model";
import { tr } from "../../shared/i18n";
import { Check } from "../../shared/ui/forms";

export const startupNames = [
  "Автозапуск",
  "Запускать Rustyshine вместе с Windows",
  "Диспетчер задач",
] as const;

/** The daily look for a newer release: a request to GitHub without data of this computer. */
export function UpdateSettings({ state, post }: PageProps) {
  return (
    <section id="updates">
      <h3>{tr("Обновления")}</h3>
      <Check
        id="update-check"
        label="Проверять раз в день, вышла ли новая версия"
        checked={!state.settings.no_update_check}
        onChange={(e) => void post("/settings/updates", { check: e.target.checked })}
      />
      <p className="hint">
        {tr(
          "Rustyshine спрашивает у GitHub, какой выпуск последний, и ничего не передаёт о компьютере. Новая версия появится на главной панели; ставится она только по вашей кнопке.",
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
      <h3>{tr("Автозапуск")}</h3>
      <Check
        id="autostart"
        label="Запускать Rustyshine вместе с Windows"
        checked={enabled}
        onChange={(e) => void post("/settings/autostart", { enabled: e.target.checked })}
      />
      <p className="hint">
        {tr(
          enabled
            ? "Moonlight подключается сразу после включения компьютера, в том числе к экрану входа Windows."
            : "После перезагрузки Rustyshine не запустится, и Moonlight не подключится, пока вы не откроете Rustyshine из меню «Пуск».",
        )}
      </p>
      <p className="hint">
        {tr(
          "Тот же переключатель есть в «Диспетчер задач → Автозагрузка». «Выход» в меню значка в трее останавливает Rustyshine до запуска из меню «Пуск».",
        )}
      </p>
    </section>
    </>
  );
}
