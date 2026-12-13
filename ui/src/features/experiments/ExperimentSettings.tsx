import { defaultExperiments, type PageProps } from "../../entities/host/model";
import { tr } from "../../shared/i18n";
import { Check, Field } from "../../shared/ui/forms";

export const experimentNames = [
  "Эксперименты",
  "Восстановление опорных кадров (RFI)",
  "Сглаживание отправки видео",
  "Курсор в шейдере NV12",
  "Приоритет GPU захвата",
  "Приоритет потоков трансляции",
  "Пакетная отправка видео",
  "Захват по композиции экрана",
  "Кодирование по приходу кадра",
  "Приоритет трафика стрима",
  "Монитор стрима на экране входа",
] as const;

type Flag =
  | "reference_invalidation"
  | "video_pacing"
  | "fused_cursor"
  | "realtime_threads"
  | "segmented_send"
  | "present_phase"
  | "encode_on_arrival"
  | "traffic_priority"
  | "sign_in_monitor";

const flags: { key: Flag; label: string; hint: string; nvenc: boolean }[] = [
  {
    key: "reference_invalidation",
    label: "Восстановление опорных кадров (RFI)",
    hint: "После потери пакетов NVENC перестаёт ссылаться на испорченные кадры вместо отправки целого ключевого кадра. Меньше рывков на Wi‑Fi.",
    nvenc: true,
  },
  {
    key: "video_pacing",
    label: "Сглаживание отправки видео",
    hint: "Пакеты кадра уходят не одной пачкой, а за доли миллисекунды, и буфер отправки больше. Может снизить потери на Wi‑Fi.",
    nvenc: false,
  },
  {
    key: "fused_cursor",
    label: "Курсор в шейдере NV12",
    hint: "Курсор рисуется в том же проходе, что и преобразование в NV12, без отдельной копии кадра. Действует, когда подготовка NV12 — шейдер.",
    nvenc: true,
  },
  {
    key: "realtime_threads",
    label: "Приоритет потоков трансляции",
    hint: "Захват кадров работает как мультимедийная задача Windows (MMCSS), а отправка видео и звука — с высоким приоритетом. Может помочь, когда игра полностью загружает процессор.",
    nvenc: false,
  },
  {
    key: "segmented_send",
    label: "Пакетная отправка видео",
    hint: "Датаграммы кадра уходят несколькими большими записями, которые сеть или сетевая карта режет сама (UDP segmentation offload). Меньше работы процессора на каждый кадр. Не действует вместе со сглаживанием отправки.",
    nvenc: false,
  },
  {
    key: "present_phase",
    label: "Захват по композиции экрана",
    hint: "Такт захвата подстраивается так, чтобы приходить сразу после того, как Windows собрала кадр рабочего стола, а не в случайной фазе. В игре на частоте стрима кадр может появляться у клиента на несколько миллисекунд раньше.",
    nvenc: false,
  },
  {
    key: "encode_on_arrival",
    label: "Кодирование по приходу кадра",
    hint: "Такт ждёт обновления рабочего стола и кодирует его сразу, как только Windows его собрала, но не чаще частоты стрима. Игра на частоте стрима попадает к клиенту без ожидания такта. Если обновления нет полтора периода, уходит повтор кадра. Только при захвате Desktop Duplication без асинхронного NVENC; вместе с ним «Захват по композиции экрана» не действует.",
    nvenc: false,
  },
  {
    key: "traffic_priority",
    label: "Приоритет трафика стрима",
    hint: "Видео и звук помечаются классом приоритета (DSCP), когда об этом просит клиент: Moonlight и Rustylight просят в локальной сети. Точка доступа Wi‑Fi отправляет такие пакеты из очередей видео и голоса, раньше загрузок и других потоков той же сети. Если, кроме стрима, в сети ничего нет, разницы не будет. Некоторые роутеры обращаются с помеченным трафиком хуже: если с ним потерь стало больше, выключите.",
    nvenc: false,
  },
  {
    key: "sign_in_monitor",
    label: "Монитор стрима на экране входа",
    hint: "Виртуальный монитор появляется уже на экране входа после закрытия RDP или перезагрузки и остаётся, пока Windows переносит консоль в ваш сеанс. Экран входа идёт в разрешении клиента, рабочий стол открывается сразу после пароля. Если выключить, такой экран входа идёт в разрешении Windows, а монитор появляется вместе с рабочим столом.",
    nvenc: false,
  },
];

const priorities = [1, 2, 3, 4, 5, 6, 7];

/** Features still being measured. They apply from the next connection. */
export function ExperimentSettings({ state, post }: PageProps) {
  const current = state.settings.experiments ?? defaultExperiments;
  const nvenc = state.capabilities.encoders.includes("NVENC");
  return (
    <section id="experiments">
      <h3>{tr("Эксперименты")}</h3>
      <p className="hint">
        {tr("Возможности, которые ещё проверяются замерами. Действуют со следующего подключения.")}
      </p>
      {flags
        .filter((flag) => nvenc || !flag.nvenc)
        .map((flag) => (
          <div key={flag.key}>
            <Check
              label={flag.label}
              checked={current[flag.key]}
              onChange={(e) =>
                void post("/settings/experiments", { [flag.key]: e.target.checked })
              }
            />
            <small>{tr(flag.hint)}</small>
          </div>
        ))}
      {nvenc && (
        <Field
          title="Приоритет GPU захвата"
          hint="Поднимает приоритет захвата и кодирования в планировщике видеокарты, когда игра загружает её полностью."
        >
          <select
            id="gpuPriority"
            value={current.gpu_priority ?? ""}
            onChange={(e) =>
              void post("/settings/experiments", {
                gpu_priority: e.target.value === "" ? null : Number(e.target.value),
              })
            }
          >
            <option value="">{tr("Как у драйвера")}</option>
            {priorities.map((p) => (
              <option key={p} value={p}>
                {p}
              </option>
            ))}
          </select>
        </Field>
      )}
    </section>
  );
}
