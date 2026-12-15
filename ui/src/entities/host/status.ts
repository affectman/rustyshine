import { diagnostic, tr } from "../../shared/i18n";
import type { HostState } from "./model";

export function statusText(state: Pick<HostState, "status" | "host_status">): string {
  const status = state.host_status;
  switch (status?.kind) {
    case "waiting":
      return tr("host.waiting_for_connection");
    case "preparing":
      return tr("host.preparing_display_and_audio");
    case "moving":
      return tr("host.session_is_moving_to_another_device");
    case "reconnecting":
      return tr("host.disconnected_waiting_up_to_60_seconds");
    case "streaming":
      return tr("host.streaming_width_x_height_fps_fps")
        .replace("{width}", String(status.width))
        .replace("{height}", String(status.height))
        .replace("{fps}", String(status.fps))
        .replace("{codec}", () => status.codec);
    case "audio_warning":
      return tr("common.audio") + ": " + diagnostic(status.detail);
    case "restoring_displays":
      return tr("host.restoring_displays") + ": " + diagnostic(status.detail);
    case "launch_failed":
      return tr("host.launch_failed") + ": " + diagnostic(status.detail);
    case "capture_interrupted":
      return tr("host.capture_interrupted") + ": " + diagnostic(status.detail);
    default:
      return diagnostic(state.status);
  }
}
