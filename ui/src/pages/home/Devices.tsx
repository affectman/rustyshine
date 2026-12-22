import { useState } from "react";
import type { Hardware } from "../../entities/host/hardware";
import type { HostState, PageProps, Profile } from "../../entities/host/model";
import { deviceName } from "../../entities/host/network";
import { presetCaption, presetMark, type PresetId } from "../../entities/host/tuning";
import { PresetCards, type PresetCard } from "../../features/presets/PresetCards";
import { PresetDetail } from "../quality/Quality";
import type { Mode } from "../../entities/mode/useMode";
import { DeviceProfileForm } from "../../features/device-profile/DeviceProfile";
import { diagnostic, tr, trHost } from "../../shared/i18n";
import { Icon } from "../../shared/ui/Icon";
import { Segmented } from "../../shared/ui/Segmented";
import { Sheet, confirmSheet } from "../../shared/ui/Sheet";
import { ActionTile, Tile } from "../../shared/ui/Tile";
import { useDraft } from "../../shared/ui/useDraft";
import { ConnectGuide } from "./ConnectGuide";

export function presetName(state: HostState, id: PresetId) {
  const preset = state.tuning?.presets.find((p) => p.id === id);
  return preset ? trHost(preset.name) : id;
}

/** "Игры", "Качество · изменено", "Как у компьютера · Баланс" or "Свои настройки". */
export function devicePreset(state: HostState, fp: string) {
  const tuning = state.tuning;
  if (!tuning) return "";
  const current = tuning.devices[fp]?.current ?? "inherit";
  if (current === "inherit") {
    const host = tuning.host.current;
    return tr("common.same_as_computer") + (host ? " · " + presetName(state, host.id) : "");
  }
  if (!current) return tr("common.custom_settings");
  return presetName(state, current.id) + (current.exact ? "" : " · " + tr("common.modified"));
}

export function screenMode(profile: Partial<Profile> | undefined) {
  if (profile?.virtual_monitor)
    return profile.exclusive
      ? "common.virtual_display_only"
      : "common.virtual_display";
  return profile?.match_mode ? "common.physical_display_in_moonlight_mode" : "common.physical_display";
}

export function Devices({
  state,
  post,
  mode,
  hardware,
}: PageProps & { mode: Mode; hardware: Hardware | null }) {
  const [open, setOpen] = useState<string | null>(null);
  const [guide, setGuide] = useState(false);
  const [saved, setSaved] = useState(false);
  const paired = new Set(state.clients);
  const unpaired = [
    ...new Set([...Object.keys(state.profiles ?? {}), ...Object.keys(state.profile_errors ?? {})]),
  ].filter((id) => !paired.has(id));
  const live = state.session.active ? state.session.client : null;
  const current = open && paired.has(open) ? open : null;
  return (
    <section className="block devices" aria-labelledby="devices-title">
      <div className="block-head">
        <h2 id="devices-title" className="section-title">
          {tr("home.devices")}
        </h2>
        {state.clients.length > 0 && (
          <p className="hint">{tr("home.select_device_to_choose_its_quality")}</p>
        )}
      </div>
      <div className="strip" id="clients">
        {state.clients.map((id) => {
          const error = state.profile_errors?.[id];
          return (
            <Tile
              key={id}
              title={deviceName(state, id)}
              live={live === id}
              warn={!!error}
              badge={
                live === id ? (
                  <span className="pill live">
                    <span className="dot live" />
                    {tr("home.live")}
                  </span>
                ) : undefined
              }
              sub={
                error ? (
                  tr("home.profile_needs_fixing")
                ) : (
                  <>
                    {devicePreset(state, id)}
                    <br />
                    {tr(screenMode(state.profiles[id]))}
                  </>
                )
              }
              onClick={() => setOpen(id)}
            />
          );
        })}
        <ActionTile
          icon="plus"
          title={tr("home.add_device")}
          sub={tr("home.rustylight_or_moonlight_confirm_pin_here")}
          onClick={() => setGuide(true)}
        />
        {unpaired.length > 0 && (
          <ActionTile
            icon="more"
            title={tr("home.saved_profiles")}
            sub={tr("home.unpaired_count").replace("{count}", String(unpaired.length))}
            onClick={() => setSaved(true)}
          />
        )}
      </div>
      {state.clients.length === 0 && (
        <p className="empty hint">
          {tr("home.add_this_pc_in_moonlight_and")}
        </p>
      )}
      <Sheet
        open={current !== null}
        onClose={() => setOpen(null)}
        title={current ? deviceName(state, current) : ""}
        wide
      >
        {current && (
          <>
            {state.profile_errors?.[current] && (
              <p className="form-error" role="alert">
                {tr("common.correct_profile_so_this_device_can")}{" "}
                {diagnostic(state.profile_errors[current])}
              </p>
            )}
            {mode === "simple" ? (
              <SimpleDevice key={current} id={current} state={state} post={post} />
            ) : (
              <DeviceProfileForm key={current} id={current} state={state} post={post} />
            )}
            <div className="sheet-actions sheet-footer">
              <button type="button" onClick={() => setOpen(null)}>
                {tr("common.done")}
              </button>
              {mode === "simple" && <Revoke id={current} state={state} post={post} onDone={() => setOpen(null)} />}
            </div>
          </>
        )}
      </Sheet>
      <ConnectGuide state={state} hardware={hardware} open={guide} onClose={() => setGuide(false)} />
      <Sheet open={saved} onClose={() => setSaved(false)} title={tr("home.saved_profiles")}>
        <p className="sheet-text">
          {tr("home.these_devices_are_no_longer_paired")}
        </p>
        <ul className="saved-list">
          {unpaired.map((id) => {
            const name = state.profiles?.[id]?.name?.trim() || id;
            return (
              <li key={id}>
                <span className="saved-name">{name}</span>
                <button
                  type="button"
                  className="action destructive"
                  onClick={async () => {
                    if (
                      await confirmSheet({
                        title: tr("home.delete_saved_profile_for_name").replace("{name}", name),
                        action: tr("common.remove"),
                        danger: true,
                      })
                    )
                      void post("/profile/remove-unpaired", { fingerprint: id });
                  }}
                >
                  {tr("home.delete_saved_profile")}
                </button>
              </li>
            );
          })}
        </ul>
        <div className="sheet-actions">
          <button type="button" onClick={() => setSaved(false)}>
            {tr("common.done")}
          </button>
        </div>
      </Sheet>
    </section>
  );
}

function Revoke({ id, state, post, onDone }: PageProps & { id: string; onDone: () => void }) {
  const name = deviceName(state, id);
  return (
    <button
      type="button"
      className="action destructive"
      onClick={async () => {
        if (
          await confirmSheet({
            title: tr("common.revoke_access_for_name").replace("{name}", name),
            body: tr("common.next_connection_will_need_pin"),
            action: tr("common.revoke_access"),
            danger: true,
          })
        ) {
          if (await post("/unpair", { fingerprint: id })) onDone();
        }
      }}
    >
      {tr("home.revoke_access")}
    </button>
  );
}

/** The simple mode: quality preset, screen, name. Every choice saves at once. */
function SimpleDevice({ id, state, post }: PageProps & { id: string }) {
  const tuning = state.tuning;
  const draft = useDraft(state.profiles[id] ?? null);
  const profile: Partial<Profile> = state.profiles[id] ?? {};
  const [name, setName] = useState(profile.name ?? "");
  const [error, setError] = useState("");
  const caps = state.capabilities;
  const canVirtual = !!caps.virtual_display || !!profile.virtual_monitor;
  const current = tuning?.devices[id]?.current ?? "inherit";
  const choose = async (preset: PresetId | "inherit") => {
    setError("");
    await post(
      "/profile/preset",
      { fingerprint: id, id: preset, previous: state.profiles[id] ?? null },
      (message) => setError(message),
    );
  };
  const saveProfile = (changes: Partial<Profile>) => {
    setError("");
    return post(
      "/profile",
      { fingerprint: id, previous: draft.base, profile: { ...profile, ...changes } },
      (message) => setError(message),
    );
  };
  const hostPreset = tuning?.host.current;
  return (
    <div className="device-simple">
      {tuning && (
        <section className="device-part" aria-labelledby={`q-${id}`}>
          <h3 id={`q-${id}`} className="part-title">
            {tr("home.quality_for_this_device")}
          </h3>
          <DevicePresetStrip id={id} state={state} choose={choose} />
          {tuning.device_presets.find((p) => p.id === "text")?.available && (
            <p className="hint">{tr("home.text_and_work_also_turns_on")}</p>
          )}
        </section>
      )}
      <section className="device-part" aria-labelledby={`s-${id}`}>
        <h3 id={`s-${id}`} className="part-title">
          {tr("common.display")}
        </h3>
        <Segmented<"physical" | "virtual">
          label={tr("common.display")}
          value={profile.virtual_monitor ? "virtual" : "physical"}
          options={[
            ["physical", tr("home.computers_monitor")],
            ...(canVirtual ? ([["virtual", tr("common.virtual_display")]] as const) : []),
          ]}
          onChange={(value) => void saveProfile({ virtual_monitor: value === "virtual" })}
        />
        <p className="hint">
          {tr(
            profile.virtual_monitor
              ? "home.rustyshine_creates_separate_display_at_devices"
              : canVirtual
                ? "home.stream_shows_your_monitor_virtual_display"
                : "home.stream_shows_your_monitor_separate_display",
          )}
        </p>
      </section>
      <section className="device-part" aria-labelledby={`n-${id}`}>
        <h3 id={`n-${id}`} className="part-title">
          {tr("home.name")}
        </h3>
        <form
          className="inline-form"
          onSubmit={async (event) => {
            event.preventDefault();
            if (await saveProfile({ name: name.trim() })) draft.reload();
          }}
        >
          <input
            aria-label={tr("common.device_name")}
            maxLength={64}
            value={name}
            placeholder={deviceName(state, id)}
            onChange={(e) => {
              draft.edit();
              setName(e.target.value);
            }}
          />
          <button disabled={name.trim() === (profile.name ?? "").trim()}>{tr("common.save")}</button>
        </form>
      </section>
      {error && (
        <p className="form-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

/** The device's preset on the client's strip: following the computer first. */
function DevicePresetStrip({
  id,
  state,
  choose,
}: {
  id: string;
  state: HostState;
  choose: (preset: PresetId | "inherit") => Promise<void>;
}) {
  const tuning = state.tuning!;
  const current = tuning.devices[id]?.current ?? "inherit";
  const active: string = current === "inherit" ? "inherit" : (current?.id ?? "custom");
  const [selected, setSelected] = useState<string>(active);
  const [busy, setBusy] = useState(false);
  const host = tuning.presets.find((p) => p.id === tuning.host.current?.id);
  const apply = async (preset: PresetId | "inherit") => {
    setBusy(true);
    await choose(preset);
    setBusy(false);
  };
  const action = (target: PresetId | "inherit", label: string) =>
    active === target ? (
      <p className="preset-active">
        <Icon name="check" />
        {tr("home.in_use_for_this_device")}
      </p>
    ) : (
      <button type="button" className="primary large" disabled={busy} onClick={() => void apply(target)}>
        {label}
      </button>
    );
  const cards: PresetCard[] = [
    {
      id: "inherit",
      name: tr("home.as_pc"),
      mark: tr("home.shared"),
      unit: host ? trHost(host.name) : tr("home.custom_settings"),
      caption: tr("home.follows_computer"),
      current: active === "inherit" ? "exact" : undefined,
      detail: (
        <>
          <p className="preset-summary">
            {tr("home.device_follows_computers_preset_and_changes")}
          </p>
          {action("inherit", tr("home.follow_computer"))}
        </>
      ),
    },
    ...tuning.device_presets
      .filter((p) => p.available)
      .map((preset): PresetCard => ({
        id: preset.id,
        name: trHost(preset.name),
        ...presetMark(preset),
        caption: tr(presetCaption[preset.id]),
        current:
          current !== "inherit" && current?.id === preset.id
            ? current.exact
              ? "exact"
              : "modified"
            : undefined,
        detail: (
          <>
            <PresetDetail preset={preset} mode="simple" reasons={null} />
            {action(preset.id, tr("home.use_for_this_device"))}
          </>
        ),
      })),
  ];
  if (active === "custom")
    cards.push({
      id: "custom",
      name: tr("common.custom"),
      mark: "—",
      unit: tr("common.manual"),
      caption: tr("home.set_in_manual_mode"),
      current: "exact",
      detail: <p className="preset-summary">{tr("home.this_devices_values_were_set_by")}</p>,
    });
  return (
    <PresetCards
      label={tr("home.quality_for_this_device")}
      cards={cards}
      selected={selected}
      onSelect={setSelected}
    />
  );
}
