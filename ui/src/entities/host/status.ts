import { diagnostic, tr } from "../../shared/i18n";
import type { HostState } from "./model";

export function statusText(state: Pick<HostState, "status" | "host_status">): string {
  const status = state.host_status;
  switch (status?.kind) {
    case "waiting":
      return tr("Ожидание подключения");
    case "preparing":
      return tr("Подготовка экрана и звука");
    case "moving":
      return tr("Сеанс переходит на другое устройство");
    case "reconnecting":
      return tr("Соединение прервано. Ожидание клиента до 60 секунд");
    case "streaming":
      return tr("Трансляция {width}×{height} · {fps} FPS · {codec}")
        .replace("{width}", String(status.width))
        .replace("{height}", String(status.height))
        .replace("{fps}", String(status.fps))
        .replace("{codec}", () => status.codec);
    case "audio_warning":
      return tr("Звук") + ": " + diagnostic(status.detail);
    case "restoring_displays":
      return tr("Восстановление экранов") + ": " + diagnostic(status.detail);
    case "launch_failed":
      return tr("Ошибка запуска") + ": " + diagnostic(status.detail);
    case "capture_interrupted":
      return tr("Захват прерван") + ": " + diagnostic(status.detail);
    default:
      return diagnostic(state.status);
  }
}
