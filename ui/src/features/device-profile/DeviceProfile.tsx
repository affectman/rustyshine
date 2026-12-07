import { useRef, useState } from "react";
import { diagnostic, tr } from "../../shared/i18n";
import { Check, Field, Options, SaveForm, str } from "../../shared/ui/forms";
import { confirmSheet } from "../../shared/ui/Sheet";
import { useDraft } from "../../shared/ui/useDraft";
import {
  inputKeys,
  inputLabels,
  type PageProps,
  type Profile,
} from "../../entities/host/model";
import {
  EncodingOverrides,
  ExtensionOverrides,
  encodingDefaults,
  extensionDefaults,
  overrideDraft,
} from "./ProfileOverrides";

function profileDraft(profile: Partial<Profile>) {
  return {
    ...overrideDraft(profile),
    audio_output: profile.audio_output ?? null,
    keyboard: profile.keyboard ?? null,
    mouse: profile.mouse ?? null,
    gamepad: profile.gamepad ?? null,
    bitrate_limit_mbps: String(profile.bitrate_limit_mbps ?? ""),
    fec_percent: String(profile.fec_percent ?? ""),
  };
}

export function DeviceProfile({ state, post, id }: { id: string } & PageProps) {
  const draft = useDraft(state.profiles[id] ?? null);
  return (
    <details className="device">
      <ProfileFields key={draft.key} state={state} post={post} id={id} draft={draft} />
    </details>
  );
}

/** Every device parameter, for the manual mode's device sheet. */
export function DeviceProfileForm({ state, post, id }: { id: string } & PageProps) {
  const draft = useDraft(state.profiles[id] ?? null);
  return (
    <div className="device device-form">
      <ProfileFields key={draft.key} state={state} post={post} id={id} draft={draft} bare />
    </div>
  );
}

function ProfileFields({ state, post, id, draft, bare }: PageProps & { id: string; bare?: boolean; draft: ReturnType<typeof useDraft<Profile | null>> }) {
  const p: Partial<Profile> = draft.base ?? {};
  const caps = state.capabilities;
  const [virtual, setVirtual] = useState(p.virtual_monitor ?? false);
  const [overrides, setOverrides] = useState(() => profileDraft(p));
  const [source, setSource] = useState("");
  const [failure, setFailure] = useState<{ field: string; message: string }>();
  const encoding = useRef<HTMLDetailsElement>(null);
  const extensions = useRef<HTMLDetailsElement>(null);
  const peers = state.clients.filter((peer) => peer !== id && !state.profile_errors?.[peer]);
  const canCopy = peers.includes(source);
  const fieldError = (field: string) => failure?.field === field ? failure.message : undefined;
  function edit(changes: Partial<typeof overrides>) {
    setOverrides((current) => ({ ...current, ...changes }));
  }
  const name = p.name || "Moonlight · " + id.slice(0, 8);
  const description = virtual
    ? p.exclusive
      ? "Только виртуальный экран"
      : "Виртуальный экран"
    : p.match_mode
      ? "Физический экран в режиме Moonlight"
      : "Физический экран";
  async function save(data: FormData, reject: (message: string) => void) {
    const optional = (value: string) => value === "" ? null : Number(value);
    const nvenc = overrides.nvenc;
    const saved = await post("/profile", {
      fingerprint: id,
      previous: draft.base,
      profile: {
        ...p,
        ...overrides,
        name: str(data, "name").trim(),
        virtual_monitor: virtual,
        exclusive: data.has("exclusive"),
        match_mode: data.has("match"),
        force_xbox: data.has("xbox"),
        desktop_idle: caps.os === "Windows" ? data.has("desktop_idle") : p.desktop_idle,
        display: str(data, "display"),
        nvenc: nvenc && { ...nvenc, vbv_increase: Number(nvenc.vbv_increase) },
        bitrate_limit_mbps: optional(overrides.bitrate_limit_mbps),
        fec_percent: optional(overrides.fec_percent),
      },
    }, (message, field) => {
      const group = field?.split(".")[0];
      const visibleEncoderField = group && Object.hasOwn(encodingDefaults, group)
        && (group === "windows_encoder" || caps.encoders.includes(group === "amf" ? "AMF" : "NVENC"));
      const section = visibleEncoderField ? encoding.current
        : group && Object.hasOwn(extensionDefaults, group) ? extensions.current : null;
      if (field && section) {
        section.open = true;
        setFailure({ field, message });
      } else {
        reject(message);
      }
    });
    if (saved) draft.reload();
    return saved;
  }
  return (
    <>
      {!bare && (
        <summary>
          {name}
          <small>{tr(description)}</small>
        </summary>
      )}
      {!bare && state.profile_errors?.[id] && (
        <p role="alert">{tr("Исправьте профиль для подключения устройства.")} {diagnostic(state.profile_errors[id])}</p>
      )}
      <SaveForm
        submit={save}
        edit={() => {
          setFailure(undefined);
          draft.edit();
        }}
        reload={draft.stale ? draft.reload : undefined}
        label="Сохранить профиль"
      >
        {(change) => (
          <>
            <Field title="Имя устройства">
              <input
                name="name"
                maxLength={64}
                defaultValue={p.name}
                placeholder={name}
              />
            </Field>
            {(caps.virtual_display !== null || p.virtual_monitor) && (
              <Check
                label="Использовать виртуальный монитор"
                checked={virtual}
                disabled={!caps.virtual_display && !p.virtual_monitor}
                onChange={(e) => setVirtual(e.target.checked)}
              />
            )}
            {caps.virtual_display === false && (
              <small>
                {tr("Для виртуального монитора нужен драйвер Rustyshine Virtual Display. Переустановите Rustyshine.")}
              </small>
            )}
            <div hidden={virtual}>
              <Field title="Физический монитор устройства">
                <select name="display" defaultValue={p.display}>
                  <Options
                    items={caps.displays}
                    selected={p.display ?? ""}
                    empty="Как у хоста"
                  />
                </select>
              </Field>
            </div>
            <div hidden={!virtual}>
              <Check
                name="exclusive"
                label="Отключать физические экраны"
                defaultChecked={p.exclusive}
              />
            </div>
            <div hidden={virtual || !caps.match_mode}>
              <Check
                name="match"
                label="Применять разрешение и частоту Moonlight"
                defaultChecked={p.match_mode}
              />
            </div>
            {caps.os === "Windows" && (
              <Check
                name="desktop_idle"
                label="Экономить при простое в Desktop и играх"
                defaultChecked={p.desktop_idle}
              />
            )}
            {(caps.gamepad !== null || p.force_xbox) && (
              <Check
                name="xbox"
                label="Всегда использовать Xbox для игр с XInput"
                defaultChecked={p.force_xbox}
              />
            )}
            <details>
              <summary>{tr("Звук, ввод и сеть устройства")}</summary>
              {(caps.audio_outputs.length > 0 || overrides.audio_output != null) && (
                <Field title="Источник звука">
                  <select
                    value={overrides.audio_output ?? "inherit"}
                    onChange={(event) => edit({ audio_output: event.target.value === "inherit" ? null : event.target.value })}
                  >
                    <option value="inherit">{tr("Как у хоста")}</option>
                    <Options
                      items={caps.audio_outputs}
                      selected={overrides.audio_output ?? ""}
                      empty="Системный"
                    />
                  </select>
                </Field>
              )}
              {inputKeys
                .filter((k) => k !== "gamepad" || caps.gamepad)
                .map((k) => (
                  <Field title={inputLabels[k]} key={k}>
                    <select
                      value={String(overrides[k] ?? "")}
                      onChange={(event) => edit({ [k]: event.target.value === "" ? null : event.target.value === "true" })}
                    >
                      <option value="">{tr("Как у хоста")}</option>
                      <option value="true">{tr("Разрешить")}</option>
                      <option value="false">{tr("Запретить")}</option>
                    </select>
                  </Field>
                ))}
              <Field title="Лимит видеобитрейта, Мбит/с" hint="0 снимает лимит.">
                <input
                  type="number"
                  min={0}
                  max={250}
                  value={overrides.bitrate_limit_mbps}
                  onChange={(event) => edit({ bitrate_limit_mbps: event.target.value })}
                  placeholder={tr("Как у хоста")}
                />
              </Field>
              <Field title="Избыточность видео (FEC), %">
                <input
                  type="number"
                  min={0}
                  max={100}
                  value={overrides.fec_percent}
                  onChange={(event) => edit({ fec_percent: event.target.value })}
                  placeholder={tr("Как у хоста")}
                />
              </Field>
            </details>
            {caps.os === "Windows" && (
              <>
                <EncodingOverrides
                  state={state}
                  overrides={overrides}
                  edit={edit}
                  reset={() => { edit(encodingDefaults); change(); }}
                  error={fieldError}
                  detailsRef={encoding}
                />
                <ExtensionOverrides
                  state={state}
                  overrides={overrides}
                  edit={edit}
                  reset={() => { edit(extensionDefaults); change(); }}
                  error={fieldError}
                  detailsRef={extensions}
                />
              </>
            )}
            {peers.length > 0 && (
              <>
                <Field title="Скопировать настройки с…">
                  <select value={canCopy ? source : ""} onChange={(event) => {
                    setSource(event.target.value);
                    event.stopPropagation();
                  }}>
                    <option value="">{tr("Выберите устройство")}</option>
                    {peers.map((peer) => (
                      <option value={peer} key={peer}>
                        {state.profiles[peer]?.name || "Moonlight · " + peer.slice(0, 8)}
                      </option>
                    ))}
                  </select>
                </Field>
                <button className="action" type="button" disabled={!canCopy} onClick={() => {
                  setOverrides(profileDraft(state.profiles[source] ?? {}));
                  change();
                }}>
                  {tr("Скопировать")}
                </button>
              </>
            )}
          </>
        )}
      </SaveForm>
      <button
        className="action destructive"
        onClick={async () => {
          if (
            await confirmSheet({
              title: tr("Отозвать доступ у «{name}»?").replace("{name}", () => name),
              body: tr("Для следующего подключения потребуется PIN."),
              action: tr("Отозвать доступ"),
              danger: true,
            })
          )
            void post("/unpair", { fingerprint: id });
        }}
      >
        {tr("Отозвать доступ")}
      </button>
    </>
  );
}
