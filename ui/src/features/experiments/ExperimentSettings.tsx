import { defaultExperiments, type PageProps } from "../../entities/host/model";
import { tr, type MessageId } from "../../shared/i18n";
import { Check, Field } from "../../shared/ui/forms";

export const experimentNames = [
  "common.experiments",
  "experiments.reference_frame_invalidation_rfi",
  "experiments.video_send_pacing",
  "experiments.cursor_in_nv12_shader",
  "experiments.capture_gpu_priority",
  "experiments.stream_thread_priority",
  "experiments.batched_video_sending",
  "experiments.capture_on_screen_composition",
  "experiments.encode_on_frame_arrival",
  "experiments.stream_traffic_priority",
  "experiments.stream_display_on_sign_in_screen",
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

const flags: { key: Flag; label: MessageId; hint: MessageId; nvenc: boolean }[] = [
  {
    key: "reference_invalidation",
    label: "experiments.reference_frame_invalidation_rfi",
    hint: "experiments.after_packet_loss_nvenc_stops_referencing",
    nvenc: true,
  },
  {
    key: "video_pacing",
    label: "experiments.video_send_pacing",
    hint: "experiments.frames_packets_leave_over_fraction_of",
    nvenc: false,
  },
  {
    key: "fused_cursor",
    label: "experiments.cursor_in_nv12_shader",
    hint: "experiments.cursor_is_drawn_in_same_pass",
    nvenc: true,
  },
  {
    key: "realtime_threads",
    label: "experiments.stream_thread_priority",
    hint: "experiments.frame_capture_runs_as_windows_multimedia",
    nvenc: false,
  },
  {
    key: "segmented_send",
    label: "experiments.batched_video_sending",
    hint: "experiments.frames_datagrams_leave_in_few_large",
    nvenc: false,
  },
  {
    key: "present_phase",
    label: "experiments.capture_on_screen_composition",
    hint: "experiments.capture_tick_adjusts_to_come_right",
    nvenc: false,
  },
  {
    key: "encode_on_arrival",
    label: "experiments.encode_on_frame_arrival",
    hint: "experiments.tick_waits_for_desktop_update_and",
    nvenc: false,
  },
  {
    key: "traffic_priority",
    label: "experiments.stream_traffic_priority",
    hint: "experiments.video_and_audio_are_marked_with",
    nvenc: false,
  },
  {
    key: "sign_in_monitor",
    label: "experiments.stream_display_on_sign_in_screen",
    hint: "experiments.virtual_display_appears_already_on_sign",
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
      <h3>{tr("common.experiments")}</h3>
      <p className="hint">
        {tr("experiments.features_still_being_measured_they_apply")}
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
          title="experiments.capture_gpu_priority"
          hint="experiments.raises_capture_and_encoding_in_gpu"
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
            <option value="">{tr("experiments.driver_default")}</option>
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
