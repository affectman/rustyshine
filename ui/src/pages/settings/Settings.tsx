import { useState, type CSSProperties, type ReactNode } from "react";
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
import { diagnostic, tr, searchText, type MessageId } from "../../shared/i18n";
import { Icon, type IconName } from "../../shared/ui/Icon";
import { go } from "../../shared/router";
import "./settings.css";

type Section = {
  id: string;
  title: MessageId;
  icon: IconName;
  simple: boolean;
  /** One form whose own heading repeats the section title. */
  single?: boolean;
  keys: string[];
  render: (simple: boolean) => ReactNode;
};

/** Keeps a conditional section's title an id, as the array's own items are. */
const asSection = (s: Section) => s;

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
      title: "common.display_and_audio",
      icon: "monitor",
      simple: true,
      single: true,
      keys: [
        "common.display_and_audio",
        "common.physical_monitor",
        "common.audio_source",
        ...c.audio_outputs.map((d) => d.name),
        ...c.displays.map((d) => d.name),
        ...(c.match_mode || c.virtual_display !== null
          ? ["common.restore_my_displays", "common.reset_display_journal"]
          : []),
      ],
      render: () => <DisplaySettings {...props} />,
    },
    {
      id: "input",
      title: "settings.input_and_rights",
      icon: "keyboard",
      simple: true,
      keys: [
        "settings.input_and_rights",
        ...settingNames.input.filter((k) => k !== "common.gamepad" || c.gamepad),
        ...(windows ? [...Object.values(accessLabels), "common.remote_input_mode"] : []),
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
          asSection({
            id: "encoding",
            title: "common.encoding",
            icon: "gpu" as const,
            simple: false,
            keys: [
              "common.encoding",
              ...encodingGroups.flatMap((g) => settingNames[g]),
              ...encoderNames,
              ...(c.encoders.includes("NVENC") && c.nvenc_bgra ? [nvencInputLabel] : []),
              ...(c.encoders.includes("NVENC") ? [nvencNv12Label] : []),
            ],
            render: () =>
              encodingGroups.map((g) => <StreamSettings key={g} {...props} group={g} />),
          }),
        ]
      : []),
    {
      id: "connection",
      title: "common.connection_quality",
      icon: "gauge",
      simple: false,
      single: true,
      keys: [...settingNames.quality],
      render: () => <StreamSettings {...props} group="quality" />,
    },
    ...(windows
      ? [
          asSection({
            id: "rustylight",
            title: "common.rustylight_features",
            icon: "sparkle" as const,
            simple: false,
            single: true,
            keys: [...rustylightNames],
            render: () => <RustylightSettings {...props} />,
          }),
        ]
      : []),
    {
      id: "network",
      title: "common.network",
      icon: "ethernet",
      simple: true,
      keys: ["common.network", "common.connection", "common.base_port", "common.ip_address", "common.vpn_address", "common.direct_internet_streaming", "UPnP"],
      render: (simple) => <NetworkSettings {...props} brief={simple} />,
    },
    {
      id: "startup",
      title: state.autostart !== undefined ? "settings.startup_and_updates" : "common.updates",
      icon: "power" as const,
      simple: true,
      single: true,
      keys: [...startupNames, "common.updates", "common.check_once_day_whether_new_version"],
      render: () => <StartupSettings {...props} />,
    },
    ...(state.admin && !state.admin.remote
      ? [
          asSection({
            id: "remote",
            title: "settings.remote_management",
            icon: "shield" as const,
            simple: false,
            keys: ["settings.remote_management", "common.https_management", "common.owner_password", "LAN", "VPN"],
            render: () => <AdminSettings {...props} />,
          }),
        ]
      : []),
    ...(windows
      ? [
          asSection({
            id: "experiments",
            title: "common.experiments",
            icon: "sparkle" as const,
            simple: false,
            single: true,
            keys: [...experimentNames],
            render: () => <ExperimentSettings {...props} />,
          }),
        ]
      : []),
    {
      id: "diagnostics",
      title: "settings.diagnostics",
      icon: "search",
      simple: false,
      keys: [
        "settings.diagnostics",
        "settings.host_codecs",
        ...c.codecs,
        ...encoderNames,
        ...c.diagnostics.map(diagnostic),
        ...(state.session.active && state.session.nvenc_input ? ["common.current_nvenc_input_format"] : []),
        ...(c.gamepad !== null ? ["Rustyshine Virtual Gamepads"] : []),
        ...(c.virtual_display !== null ? ["Rustyshine Virtual Display"] : []),
      ],
      render: () => <Diagnostics state={state} hardware={hardware} />,
    },
  ];
  const simple = mode === "simple";
  const visible = sections.filter((s) => !simple || s.simple);
  const matches = (s: Section) => s.keys.some((k) => searchText(k).toLocaleLowerCase().includes(q));
  const found = q ? visible.filter(matches) : [];
  const hidden = q && simple ? sections.filter((s) => !s.simple && matches(s)) : [];
  const active = visible.find((s) => s.id === section) ?? visible[0];
  const shown = q ? found : [active];
  const wanted = section && !visible.some((s) => s.id === section) ? sections.find((s) => s.id === section) : null;
  return (
    <div className="settings">
      <aside className="settings-side">
        {/* A long word ("EINSTELLUNGEN") gets a smaller size instead of leaving the column. */}
        <h1 className="settings-title" style={{ "--letters": tr("common.settings").length } as CSSProperties}>
          {tr("common.settings")}
        </h1>
        <label className="search">
          <Icon name="search" size={18} />
          <span className="visually-hidden">{tr("settings.search_settings")}</span>
          <input
            id="searchSettings"
            type="search"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder={tr("settings.display_audio_bitrate")}
          />
        </label>
        <nav className="section-tabs" aria-label={tr("settings.settings_sections")}>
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
            {tr("settings.encoder_and_network_fine_tuning_and")}{" "}
            <button type="button" className="action" onClick={() => setMode("manual")}>
              {tr("settings.switch")}
            </button>
          </p>
        )}
      </aside>
      <div className="settings-content">
        {wanted && !q && (
          <p className="notice switch-note">
            {tr("settings.name_is_available_in_manual_mode").replace("{name}", tr(wanted.title))}{" "}
            <button type="button" className="action" onClick={() => setMode("manual")}>
              {tr("settings.switch")}
            </button>
          </p>
        )}
        {q && !found.length && !hidden.length && <p className="hint">{tr("settings.no_matching_settings")}</p>}
        {hidden.length > 0 && (
          <p className="notice switch-note">
            {tr("settings.also_found_in_manual_mode_list").replace(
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
              {tr("settings.switch")}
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
          <dt>{tr("settings.host_codecs")}</dt>
          <dd>{c.codecs.join(", ") || tr("settings.no_codecs_available")}</dd>
        </div>
        {c.encoders.length > 0 && (
          <div>
            <dt>{tr("common.encoder")}</dt>
            <dd>{c.encoders.join(", ")}</dd>
          </div>
        )}
        {state.session.active && state.session.nvenc_input && (
          <div>
            <dt>{tr("common.current_nvenc_input_format")}</dt>
            <dd>{state.session.nvenc_input}</dd>
          </div>
        )}
        {c.virtual_display !== null && (
          <div>
            <dt>{tr("common.virtual_display")}</dt>
            <dd>
              {tr(c.virtual_display ? "settings.rustyshine_virtual_display_is_running" : "settings.rustyshine_virtual_display_driver_not_installed")}
            </dd>
          </div>
        )}
        {c.gamepad !== null && (
          <div>
            <dt>{tr("common.gamepads")}</dt>
            <dd>
              {tr(c.gamepad ? "settings.rustyshine_virtual_gamepads_is_running" : "settings.rustyshine_virtual_gamepads_driver_not_installed")}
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
          <h3>{tr("settings.graphics_cards")}</h3>
          {report.gpus.map((g) => (
            <div key={g.name + g.device_id} className="gpu-block">
              <p className="gpu-block-title">
                {g.name}
                {g.preferred && <span className="pill">{tr("settings.primary")}</span>}
              </p>
              <p className="hint">
                {[
                  g.vendor,
                  `${g.vendor_id.toString(16).padStart(4, "0")}:${g.device_id.toString(16).padStart(4, "0")}`,
                  g.driver && tr("common.driver_value").replace("{value}", g.driver),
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
                      <th scope="col">{tr("settings.maximum")}</th>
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
          <h3>{tr("settings.network_adapters")}</h3>
          <ul className="diagnostic-list">
            {report.network.map((a) => (
              <li key={a.name + a.addresses.join()}>
                {a.name} · {a.kind}
                {a.link_mbps ? " · " + linkSpeed(a.link_mbps) : ""} · {a.addresses.join(", ")}
                {a.default_route ? " · " + tr("settings.default_route") : ""}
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
      <span className="visually-hidden">{tr("settings.yes")}</span>
    </span>
  ) : (
    <span className="dim">{tr("common.no")}</span>
  );
}
