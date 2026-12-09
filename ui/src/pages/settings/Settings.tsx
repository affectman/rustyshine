import { useState, type ReactNode } from "react";
import type { PageProps } from "../../entities/host/model";
import type { Hardware } from "../../entities/host/hardware";
import { linkSpeed, memory } from "../../entities/host/hardware";
import { nvencInputLabel, nvencNv12Label } from "../../entities/host/encoding";
import type { Mode } from "../../entities/mode/useMode";
import { DisplaySettings } from "../../features/display/DisplaySettings";
import { ExperimentSettings, experimentNames } from "../../features/experiments/ExperimentSettings";
import { AdminSettings, NetworkSettings } from "../../features/network/NetworkSettings";
import { RustylightSettings, rustylightNames } from "../../features/rustylight/RustylightSettings";
import { SessionAccessSettings, accessLabels } from "../../features/stream-settings/SessionAccess";
import { StreamSettings, settingNames, type Group } from "../../features/stream-settings/StreamSettings";
import { StartupSettings, startupNames } from "../../features/startup/StartupSettings";
import { diagnostic, tr } from "../../shared/i18n";
import { Icon, type IconName } from "../../shared/ui/Icon";
import { go } from "../../shared/router";
import "./settings.css";

type Section = {
  id: string;
  title: string;
  icon: IconName;
  simple: boolean;
  /** One form whose own heading repeats the section title. */
  single?: boolean;
  keys: string[];
  render: (simple: boolean) => ReactNode;
};

const aliases: Record<string, string> = {
  NVENC: "NVIDIA NVENC",
  AMF: "AMD AMF",
  "Quick Sync": "Intel Quick Sync",
  vah264lpenc: "VA-API, low power",
  vah264enc: "VA-API",
  nvh264enc: "NVIDIA NVENC",
  openh264enc: "OpenH264",
};

export function Settings({
  state,
  post,
  mode,
  setMode,
  section,
  hardware,
}: PageProps & {
  mode: Mode;
  setMode: (mode: Mode) => void;
  section: string | null;
  hardware: Hardware | null;
}) {
  const [search, setSearch] = useState("");
  const q = search.trim().toLocaleLowerCase();
  const props = { state, post };
  const c = state.capabilities;
  const windows = c.os === "Windows";
  const encoderNames = c.encoders.flatMap((e) => [e, aliases[e] ?? e]);
  const encodingGroups: Group[] = [];
  if (windows) encodingGroups.push("windows");
  if (c.encoders.includes("NVENC")) encodingGroups.push("nvenc");
  if (c.encoders.includes("AMF")) encodingGroups.push("amf");
  if (c.os === "Linux") encodingGroups.push("linux");
  const sections: Section[] = [
    {
      id: "display",
      title: "Экран и звук",
      icon: "monitor",
      simple: true,
      single: true,
      keys: [
        "Экран и звук",
        "Физический монитор",
        "Источник звука",
        ...c.audio_outputs.map((d) => d.name),
        ...c.displays.map((d) => d.name),
        ...(c.match_mode || c.virtual_display !== null
          ? ["Восстановить мои экраны", "Сбросить журнал экранов"]
          : []),
      ],
      render: () => <DisplaySettings {...props} />,
    },
    {
      id: "input",
      title: "Ввод и права",
      icon: "keyboard",
      simple: true,
      keys: [
        "Ввод и права",
        ...settingNames.input.filter((k) => k !== "Геймпад" || c.gamepad),
        ...(windows ? [...Object.values(accessLabels), "Режим удалённого ввода"] : []),
      ],
      render: () => (
        <>
          <StreamSettings {...props} group="input" />
          {windows && <SessionAccessSettings {...props} />}
        </>
      ),
    },
    ...(encodingGroups.length
      ? [
          {
            id: "encoding",
            title: "Кодирование",
            icon: "gpu" as const,
            simple: false,
            keys: [
              "Кодирование",
              ...encodingGroups.flatMap((g) => settingNames[g]),
              ...encoderNames,
              ...(c.encoders.includes("NVENC") && c.nvenc_bgra ? [nvencInputLabel] : []),
              ...(c.encoders.includes("NVENC") ? [nvencNv12Label] : []),
            ],
            render: () =>
              encodingGroups.map((g) => <StreamSettings key={g} {...props} group={g} />),
          },
        ]
      : []),
    {
      id: "connection",
      title: "Качество соединения",
      icon: "gauge",
      simple: false,
      single: true,
      keys: [...settingNames.quality],
      render: () => <StreamSettings {...props} group="quality" />,
    },
    ...(windows
      ? [
          {
            id: "rustylight",
            title: "Возможности Rustylight",
            icon: "sparkle" as const,
            simple: false,
            single: true,
            keys: [...rustylightNames],
            render: () => <RustylightSettings {...props} />,
          },
        ]
      : []),
    {
      id: "network",
      title: "Сеть",
      icon: "ethernet",
      simple: true,
      keys: ["Сеть", "Подключение", "Базовый порт", "IP-адрес", "Адрес VPN", "Прямой стрим из интернета", "UPnP"],
      render: (simple) => <NetworkSettings {...props} brief={simple} />,
    },
    ...(state.autostart !== undefined
      ? [
          {
            id: "startup",
            title: "Автозапуск",
            icon: "power" as const,
            simple: true,
            single: true,
            keys: [...startupNames],
            render: () => <StartupSettings {...props} />,
          },
        ]
      : []),
    ...(state.admin && !state.admin.remote
      ? [
          {
            id: "remote",
            title: "Удалённое управление",
            icon: "shield" as const,
            simple: false,
            keys: ["Удалённое управление", "Управление через HTTPS", "Пароль владельца", "LAN", "VPN"],
            render: () => <AdminSettings {...props} />,
          },
        ]
      : []),
    ...(windows
      ? [
          {
            id: "experiments",
            title: "Эксперименты",
            icon: "sparkle" as const,
            simple: false,
            single: true,
            keys: [...experimentNames],
            render: () => <ExperimentSettings {...props} />,
          },
        ]
      : []),
    {
      id: "diagnostics",
      title: "Диагностика",
      icon: "search",
      simple: false,
      keys: [
        "Диагностика",
        "Кодеки хоста",
        ...c.codecs,
        ...encoderNames,
        ...c.diagnostics.map(diagnostic),
        ...(state.session.active && state.session.nvenc_input ? ["Текущий формат входа NVENC"] : []),
        ...(c.gamepad !== null ? ["Rustyshine Virtual Gamepads"] : []),
        ...(c.virtual_display !== null ? ["Rustyshine Virtual Display"] : []),
      ],
      render: () => <Diagnostics state={state} hardware={hardware} />,
    },
  ];
  const simple = mode === "simple";
  const visible = sections.filter((s) => !simple || s.simple);
  const matches = (s: Section) => s.keys.some((k) => (tr(k) + " " + k).toLocaleLowerCase().includes(q));
  const found = q ? visible.filter(matches) : [];
  const hidden = q && simple ? sections.filter((s) => !s.simple && matches(s)) : [];
  const active = visible.find((s) => s.id === section) ?? visible[0];
  const shown = q ? found : [active];
  const wanted = section && !visible.some((s) => s.id === section) ? sections.find((s) => s.id === section) : null;
  return (
    <div className="settings">
      <aside className="settings-side">
        <h1 className="settings-title">{tr("Настройки")}</h1>
        <label className="search">
          <Icon name="search" size={18} />
          <span className="visually-hidden">{tr("Поиск настроек")}</span>
          <input
            id="searchSettings"
            type="search"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder={tr("Экран, звук, битрейт…")}
          />
        </label>
        <nav className="section-tabs" aria-label={tr("Разделы настроек")}>
          {visible.map((s) => (
            <a
              key={s.id}
              href={"#settings/" + s.id}
              aria-current={!q && s.id === active.id ? "page" : undefined}
              className={q && !found.includes(s) ? "faded" : undefined}
              onClick={() => setSearch("")}
            >
              <Icon name={s.icon} size={18} />
              {tr(s.title)}
            </a>
          ))}
        </nav>
        {simple && (
          <p className="side-note">
            {tr("Тонкая настройка кодировщика, сети и диагностика — в режиме «Вручную».")}{" "}
            <button type="button" className="action" onClick={() => setMode("manual")}>
              {tr("Переключить")}
            </button>
          </p>
        )}
      </aside>
      <div className="settings-content">
        {wanted && !q && (
          <p className="notice switch-note">
            {tr("Раздел «{name}» доступен в режиме «Вручную».").replace("{name}", tr(wanted.title))}{" "}
            <button type="button" className="action" onClick={() => setMode("manual")}>
              {tr("Переключить")}
            </button>
          </p>
        )}
        {q && !found.length && !hidden.length && <p className="hint">{tr("Настройки не найдены")}</p>}
        {hidden.length > 0 && (
          <p className="notice switch-note">
            {tr("Ещё найдено в режиме «Вручную»: {list}.").replace(
              "{list}",
              hidden.map((s) => tr(s.title)).join(", "),
            )}{" "}
            <button
              type="button"
              className="action"
              onClick={() => {
                setMode("manual");
                go("#settings/" + hidden[0].id);
              }}
            >
              {tr("Переключить")}
            </button>
          </p>
        )}
        {sections.map((s) => (
          <section
            key={s.id}
            className={"settings-section" + (s.single ? " single" : "")}
            aria-labelledby={"settings-" + s.id}
            hidden={!shown.includes(s)}
          >
            <h2 id={"settings-" + s.id} className="section-title settings-section-title">
              {tr(s.title)}
            </h2>
            {s.render(simple)}
          </section>
        ))}
      </div>
    </div>
  );
}

function Diagnostics({ state, hardware }: { state: PageProps["state"]; hardware: Hardware | null }) {
  const c = state.capabilities;
  const report = hardware?.report;
  return (
    <section className="diagnostics">
      <dl className="facts">
        <div>
          <dt>{tr("Кодеки хоста")}</dt>
          <dd>{c.codecs.join(", ") || tr("Нет доступных кодеков")}</dd>
        </div>
        {c.encoders.length > 0 && (
          <div>
            <dt>{tr("Кодировщик")}</dt>
            <dd>{c.encoders.join(", ")}</dd>
          </div>
        )}
        {state.session.active && state.session.nvenc_input && (
          <div>
            <dt>{tr("Текущий формат входа NVENC")}</dt>
            <dd>{state.session.nvenc_input}</dd>
          </div>
        )}
        {c.virtual_display !== null && (
          <div>
            <dt>{tr("Виртуальный экран")}</dt>
            <dd>
              {tr(c.virtual_display ? "Rustyshine Virtual Display работает" : "Драйвер Rustyshine Virtual Display не установлен")}
            </dd>
          </div>
        )}
        {c.gamepad !== null && (
          <div>
            <dt>{tr("Геймпады")}</dt>
            <dd>
              {tr(c.gamepad ? "Rustyshine Virtual Gamepads работает" : "Драйвер Rustyshine Virtual Gamepads не установлен")}
            </dd>
          </div>
        )}
      </dl>
      {c.diagnostics.length > 0 && (
        <ul id="diagnostics" className="diagnostic-list">
          {c.diagnostics.map((d) => (
            <li key={d}>{diagnostic(d)}</li>
          ))}
        </ul>
      )}
      {report && (
        <>
          <h3>{tr("Видеокарты")}</h3>
          {report.gpus.map((g) => (
            <div key={g.name + g.device_id} className="gpu-block">
              <p className="gpu-block-title">
                {g.name}
                {g.preferred && <span className="pill">{tr("основная")}</span>}
              </p>
              <p className="hint">
                {[
                  g.vendor,
                  `${g.vendor_id.toString(16).padStart(4, "0")}:${g.device_id.toString(16).padStart(4, "0")}`,
                  g.driver && tr("драйвер {value}").replace("{value}", g.driver),
                  g.vram_mb ? memory(g.vram_mb) : null,
                  g.encoder,
                  g.codecs.join(", "),
                ]
                  .filter(Boolean)
                  .join(" · ")}
              </p>
              {g.nvenc && g.nvenc.codecs.length > 0 && (
                <table className="caps-table">
                  <thead>
                    <tr>
                      <th scope="col">NVENC</th>
                      <th scope="col">{tr("Максимум")}</th>
                      <th scope="col">10-bit</th>
                      <th scope="col">4:4:4</th>
                      <th scope="col">Async</th>
                      <th scope="col">RFI</th>
                    </tr>
                  </thead>
                  <tbody>
                    {g.nvenc.codecs.map((k) => (
                      <tr key={k.codec}>
                        <th scope="row">{k.codec}</th>
                        <td>
                          {k.max_width} × {k.max_height}
                        </td>
                        <td><Yes value={k.bit10} /></td>
                        <td><Yes value={k.yuv444} /></td>
                        <td><Yes value={k.async_encode} /></td>
                        <td><Yes value={k.ref_invalidation} /></td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
            </div>
          ))}
          <h3>{tr("Сетевые адаптеры")}</h3>
          <ul className="diagnostic-list">
            {report.network.map((a) => (
              <li key={a.name + a.addresses.join()}>
                {a.name} · {a.kind}
                {a.link_mbps ? " · " + linkSpeed(a.link_mbps) : ""} · {a.addresses.join(", ")}
                {a.default_route ? " · " + tr("маршрут по умолчанию") : ""}
              </li>
            ))}
          </ul>
          {report.diagnostics.length > 0 && (
            <ul className="diagnostic-list">
              {report.diagnostics.map((d) => (
                <li key={d}>{diagnostic(d)}</li>
              ))}
            </ul>
          )}
        </>
      )}
    </section>
  );
}

function Yes({ value }: { value: boolean }) {
  return value ? (
    <span className="yes">
      <Icon name="check" size={16} />
      <span className="visually-hidden">{tr("да")}</span>
    </span>
  ) : (
    <span className="dim">{tr("нет")}</span>
  );
}
