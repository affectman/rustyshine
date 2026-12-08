import type { PageProps } from "../../entities/host/model";
import { tr } from "../../shared/i18n";
import { Check } from "../../shared/ui/forms";

export const startupNames = [
  "Автозапуск",
  "Запускать Rustyshine вместе с Windows",
  "Диспетчер задач",
] as const;

/** The startup entry of the installed host: the same switch as in Task Manager. */
export function StartupSettings({ state, post }: PageProps) {
  const enabled = state.autostart;
  if (enabled === undefined) return null;
  return (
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
  );
}
