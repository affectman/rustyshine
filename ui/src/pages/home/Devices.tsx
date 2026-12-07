import { useState } from "react";
import type { HostState, PageProps, Profile } from "../../entities/host/model";
import { deviceName } from "../../entities/host/network";
import { presetCaption, presetMark, type PresetId } from "../../entities/host/tuning";
import { PresetCards, type PresetCard } from "../../features/presets/PresetCards";
import { PresetDetail } from "../quality/Quality";
import type { Mode } from "../../entities/mode/useMode";
import { DeviceProfileForm } from "../../features/device-profile/DeviceProfile";
import { diagnostic, tr } from "../../shared/i18n";
import { Icon } from "../../shared/ui/Icon";
import { Segmented } from "../../shared/ui/Segmented";
import { Sheet, confirmSheet } from "../../shared/ui/Sheet";
import { ActionTile, Tile } from "../../shared/ui/Tile";
import { useDraft } from "../../shared/ui/useDraft";
import { ConnectGuide } from "./ConnectGuide";

export function presetName(state: HostState, id: PresetId) {
  const preset = state.tuning?.presets.find((p) => p.id === id);
  return preset ? tr(preset.name) : id;
}

/** "Игры", "Качество · изменено", "Как у компьютера · Баланс" or "Свои настройки". */
export function devicePreset(state: HostState, fp: string) {
  const tuning = state.tuning;
  if (!tuning) return "";
  const current = tuning.devices[fp]?.current ?? "inherit";
  if (current === "inherit") {
    const host = tuning.host.current;
    return tr("Как у компьютера") + (host ? " · " + presetName(state, host.id) : "");
  }
  if (!current) return tr("Свои настройки");
  return presetName(state, current.id) + (current.exact ? "" : " · " + tr("изменено"));
}

export function screenMode(profile: Partial<Profile> | undefined) {
  if (profile?.virtual_monitor)
    return profile.exclusive
      ? "Только виртуальный экран"
      : "Виртуальный экран";
  return profile?.match_mode ? "Физический экран в режиме Moonlight" : "Физический экран";
}

export function Devices({ state, post, mode }: PageProps & { mode: Mode }) {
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
          {tr("Устройства")}
        </h2>
        {state.clients.length > 0 && (
          <p className="hint">{tr("Нажмите на устройство, чтобы выбрать качество и экран для него.")}</p>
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
                    {tr("Идёт")}
                  </span>
                ) : undefined
              }
              sub={
                error ? (
                  tr("Профиль нужно исправить")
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
          title={tr("Добавить устройство")}
          sub={tr("Rustylight или Moonlight, PIN подтверждается здесь")}
          onClick={() => setGuide(true)}
        />
        {unpaired.length > 0 && (
          <ActionTile
            icon="more"
            title={tr("Сохранённые профили")}
            sub={tr("Без сопряжения: {count}").replace("{count}", String(unpaired.length))}
            onClick={() => setSaved(true)}
          />
        )}
      </div>
      {state.clients.length === 0 && (
        <p className="empty hint">
          {tr("Добавьте этот ПК в Moonlight и подтвердите PIN. Здесь появятся настройки экрана для устройства.")}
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
                {tr("Исправьте профиль для подключения устройства.")}{" "}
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
                {tr("Готово")}
              </button>
              {mode === "simple" && <Revoke id={current} state={state} post={post} onDone={() => setOpen(null)} />}
            </div>
          </>
        )}
      </Sheet>
      <ConnectGuide state={state} open={guide} onClose={() => setGuide(false)} />
      <Sheet open={saved} onClose={() => setSaved(false)} title={tr("Сохранённые профили")}>
        <p className="sheet-text">
          {tr("Эти устройства больше не сопряжены. Их настройки вернутся, если устройство снова пройдёт сопряжение.")}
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
                        title: tr("Удалить сохранённый профиль «{name}»?").replace("{name}", name),
                        action: tr("Удалить"),
                        danger: true,
                      })
                    )
                      void post("/profile/remove-unpaired", { fingerprint: id });
                  }}
                >
                  {tr("Удалить сохранённый профиль")}
                </button>
              </li>
            );
          })}
        </ul>
        <div className="sheet-actions">
          <button type="button" onClick={() => setSaved(false)}>
            {tr("Готово")}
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
            title: tr("Отозвать доступ у «{name}»?").replace("{name}", name),
            body: tr("Для следующего подключения потребуется PIN."),
            action: tr("Отозвать доступ"),
            danger: true,
          })
        ) {
          if (await post("/unpair", { fingerprint: id })) onDone();
        }
      }}
    >
      {tr("Отозвать доступ…")}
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
            {tr("Качество для этого устройства")}
          </h3>
          <DevicePresetStrip id={id} state={state} choose={choose} />
          {tuning.device_presets.find((p) => p.id === "text")?.available && (
            <p className="hint">{tr("«Текст и работа» также включает экономию при простое рабочего стола.")}</p>
          )}
        </section>
      )}
      <section className="device-part" aria-labelledby={`s-${id}`}>
        <h3 id={`s-${id}`} className="part-title">
          {tr("Экран")}
        </h3>
        <Segmented<"physical" | "virtual">
          label={tr("Экран")}
          value={profile.virtual_monitor ? "virtual" : "physical"}
          options={[
            ["physical", tr("Монитор компьютера")],
            ...(canVirtual ? ([["virtual", tr("Виртуальный экран")]] as const) : []),
          ]}
          onChange={(value) => void saveProfile({ virtual_monitor: value === "virtual" })}
        />
        <p className="hint">
          {tr(
            profile.virtual_monitor
              ? "Rustyshine создаёт отдельный экран под разрешение устройства и убирает его после сеанса."
              : canVirtual
                ? "Трансляция показывает ваш монитор. Виртуальный экран подстраивается под разрешение устройства — удобно для ноутбуков и планшетов."
                : "Трансляция показывает ваш монитор. Для отдельного экрана под устройство нужен драйвер Rustyshine Virtual Display.",
          )}
        </p>
      </section>
      <section className="device-part" aria-labelledby={`n-${id}`}>
        <h3 id={`n-${id}`} className="part-title">
          {tr("Имя")}
        </h3>
        <form
          className="inline-form"
          onSubmit={async (event) => {
            event.preventDefault();
            if (await saveProfile({ name: name.trim() })) draft.reload();
          }}
        >
          <input
            aria-label={tr("Имя устройства")}
            maxLength={64}
            value={name}
            placeholder={deviceName(state, id)}
            onChange={(e) => {
              draft.edit();
              setName(e.target.value);
            }}
          />
          <button disabled={name.trim() === (profile.name ?? "").trim()}>{tr("Сохранить")}</button>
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
        {tr("Используется для этого устройства")}
      </p>
    ) : (
      <button type="button" className="primary large" disabled={busy} onClick={() => void apply(target)}>
        {label}
      </button>
    );
  const cards: PresetCard[] = [
    {
      id: "inherit",
      name: tr("Как у ПК"),
      mark: tr("Общий"),
      unit: host ? tr(host.name) : tr("свои настройки"),
      caption: tr("следует за компьютером"),
      current: active === "inherit" ? "exact" : undefined,
      detail: (
        <>
          <p className="preset-summary">
            {tr("Устройство следует пресету компьютера и меняется вместе с ним.")}
          </p>
          {action("inherit", tr("Следовать компьютеру"))}
        </>
      ),
    },
    ...tuning.device_presets
      .filter((p) => p.available)
      .map((preset): PresetCard => ({
        id: preset.id,
        name: tr(preset.name),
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
            {action(preset.id, tr("Включить для этого устройства"))}
          </>
        ),
      })),
  ];
  if (active === "custom")
    cards.push({
      id: "custom",
      name: tr("Свой"),
      mark: "—",
      unit: tr("вручную"),
      caption: tr("Заданы в режиме «Вручную»"),
      current: "exact",
      detail: <p className="preset-summary">{tr("Значения этого устройства заданы вручную. Выберите пресет, чтобы заменить их.")}</p>,
    });
  return (
    <PresetCards
      label={tr("Качество для этого устройства")}
      cards={cards}
      selected={selected}
      onSelect={setSelected}
    />
  );
}
