import { useState } from "react";
import type { Network, PageProps } from "../../entities/host/model";
import { tr, diagnostic } from "../../shared/i18n";
import { Check, Field, SaveForm, str } from "../../shared/ui/forms";
import { useDraft } from "../../shared/ui/useDraft";

export function NetworkSettings({ state, post, brief }: PageProps & { brief?: boolean }) {
  const draft = useDraft(state.network.saved);
  return <NetworkSettingsForm key={draft.key} state={state} post={post} draft={draft} brief={brief} />;
}

function NetworkSettingsForm({ state, post, draft, brief }: PageProps & { brief?: boolean; draft: ReturnType<typeof useDraft<Network>> }) {
  const n = state.network;
  const config = draft.base;
  const [base, setBase] = useState(String(n.cli.base ?? config.base));
  const [bind, setBind] = useState(n.cli.bind ?? config.bind);
  const [vpn, setVpn] = useState(config.vpn ?? "");
  const [direct, setDirect] = useState(config.direct);
  const [upnp, setUpnp] = useState(config.upnp);
  const ipv6 = bind.includes(":");
  // CLI can override the live listener while the saved IPv4 profile retains its VPN.
  const savedIpv6 = (n.cli.bind != null ? config.bind : bind).includes(":");
  const isIpv6 = (address: string) => address.includes(":");
  const isLinkLocal = (address: string) => /^fe[89ab][0-9a-f]:/i.test(address);
  const endpoint = (address: string) =>
    `${isIpv6(address) ? `[${address}]` : address}:${n.active.base}`;
  const options = n.interfaces.map((i) => (
    <option key={i.address + i.name} value={i.address}>
      {i.name} · {i.address}
    </option>
  ));
  const missingOption = (value: string) =>
    value && !n.interfaces.some((i) => i.address === value)
      ? <option value={value}>{value} · {tr("common.unavailable")}</option>
      : null;
  const addresses = n.interfaces.filter((i) =>
    n.active.bind === "0.0.0.0"
      ? !isIpv6(i.address) && !i.address.startsWith("127.")
      : n.active.bind === "::"
        ? isIpv6(i.address) && i.address !== "::1" && !isLinkLocal(i.address)
        : n.active.bind === i.address,
  );
  return (
    <section>
      <h3>{tr("common.connection")}</h3>
      <dl>
        <div>
          <dt>{tr("network.current_moonlight_address")}</dt>
          <dd>
            {addresses
              .map((i) => endpoint(i.address))
              .join(" · ") || endpoint(isIpv6(n.active.bind) ? "::1" : "127.0.0.1")}
            {isLinkLocal(n.active.bind) && (
              <small>{tr("network.for_link_local_ipv6_specify_interface")}</small>
            )}
          </dd>
        </div>
        <div>
          <dt>{tr("network.streaming_ports")}</dt>
          <dd>
            TCP {n.tcp.join(", ")}
            <br />
            UDP {n.udp.join(", ")}
          </dd>
        </div>
        <div>
          <dt>{tr("common.owner_panel")}</dt>
          <dd>127.0.0.1:{n.panel_port}</dd>
        </div>
      </dl>
      {brief ? (
        <p className="hint">
          {tr("network.address_port_vpn_and_internet_access")}
        </p>
      ) : (
      <SaveForm
        label="network.save_for_restart"
        edit={draft.edit}
        reload={draft.stale ? draft.reload : undefined}
        reset={() => {
          setBase(String(n.cli.base ?? 47989));
          setBind(n.cli.bind ?? "0.0.0.0");
          setVpn("");
          setDirect(false);
          setUpnp(false);
        }}
        submit={async (_, reject) => {
          const saved = await post("/settings/network", {
            previous: config,
            bind: n.cli.bind ? config.bind : bind,
            base: n.cli.base ? config.base : Number(base),
            vpn: savedIpv6 ? null : vpn || null,
            direct,
            upnp: !savedIpv6 && direct && upnp,
          }, reject);
          if (saved) draft.reload();
          return saved;
        }}
      >
        <Field
          title="common.ip_address"
          hint={n.cli.bind ? "network.set_by_launch_argument" : undefined}
        >
          <select
            name="bind"
            disabled={n.cli.bind != null}
            value={bind}
            onChange={(e) => setBind(e.target.value)}
          >
            <option value="0.0.0.0">{tr("network.all_ipv4_interfaces")}</option>
            <option value="::">{tr("network.all_ipv6_interfaces")}</option>
            {bind !== "0.0.0.0" && bind !== "::" && missingOption(bind)}
            {options}
          </select>
        </Field>
        <Field
          title="common.base_port"
          hint={n.cli.base ? "network.set_by_launch_argument" : undefined}
        >
          <input
            type="number"
            name="base"
            min={1029}
            max={65514}
            required
            disabled={n.cli.base != null}
            value={base}
            onChange={(e) => setBase(e.target.value)}
          />
        </Field>
        <Field
          title="common.vpn_address"
          hint="network.choose_local_wireguard_or_tailscale_address"
        >
          <select
            name="vpn"
            disabled={ipv6}
            value={ipv6 ? "" : vpn}
            onChange={(e) => setVpn(e.target.value)}
          >
            <option value="">{tr("common.off")}</option>
            {!ipv6 && missingOption(vpn)}
            {options.filter((i) => !isIpv6(i.props.value) && !String(i.props.value).startsWith("127."))}
          </select>
        </Field>
        <Check
          label="common.direct_internet_streaming"
          checked={direct}
          onChange={(e) => {
            setDirect(e.target.checked);
            if (!e.target.checked) setUpnp(false);
          }}
        />
        <Check
          label="network.automatic_port_forwarding_upnp"
          checked={!ipv6 && upnp}
          disabled={ipv6 || !direct}
          onChange={(e) => setUpnp(e.target.checked)}
        />
        <small>{tr("network.applies_after_restarting_host")}</small>
      </SaveForm>
      )}
      {n.pending && (
        <output>{tr("network.settings_saved_for_restart")}</output>
      )}
      {n.warning && <p>{diagnostic(n.warning)}</p>}
    </section>
  );
}
export function AdminSettings({ state, post }: PageProps) {
  const admin = state.admin;
  if (!admin || admin.remote) return null;
  return (
    <section>
      <h3>{tr("common.https_management")}</h3>
      {admin.address && (
        <p>
          <a href={"https://" + admin.address}>{admin.address}</a>
        </p>
      )}
      {admin.fingerprint && (
        <small>
          SHA-256 <code>{admin.fingerprint}</code>
        </small>
      )}
      {admin.error && <p role="alert">{diagnostic(admin.error)}</p>}
      <SaveForm
        label="network.enable"
        submit={(d) =>
          post("/admin/config", {
            address: str(d, "address"),
            password: str(d, "password"),
          })
        }
      >
        <Field title="network.panel_network_address">
          <select
            required
            name="address"
            defaultValue={admin.address?.split(":")[0] ?? ""}
          >
            <option value="" disabled>
              {tr("network.ipv4_address")}
            </option>
            {state.network.interfaces
              .filter((i) => !i.address.includes(":") && !i.address.startsWith("127."))
              .map((i) => (
                <option key={i.address} value={i.address}>
                  {i.name} · {i.address}
                </option>
              ))}
          </select>
        </Field>
        <Field title="common.owner_password">
          <input
            type="password"
            autoComplete="new-password"
            minLength={12}
            maxLength={128}
            name="password"
            required
          />
        </Field>
      </SaveForm>
      {admin.address && (
        <button
          type="button"
          onClick={() => void post("/admin/config", { address: null })}
        >
          {tr("network.disable")}
        </button>
      )}
    </section>
  );
}
