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
      ? <option value={value}>{value} · {tr("недоступно")}</option>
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
      <h3>{tr("Подключение")}</h3>
      <dl>
        <div>
          <dt>{tr("Текущий адрес Moonlight")}</dt>
          <dd>
            {addresses
              .map((i) => endpoint(i.address))
              .join(" · ") || endpoint(isIpv6(n.active.bind) ? "::1" : "127.0.0.1")}
            {isLinkLocal(n.active.bind) && (
              <small>{tr("Для подключения по локальному IPv6 укажите зону интерфейса на устройстве с Moonlight.")}</small>
            )}
          </dd>
        </div>
        <div>
          <dt>{tr("Порты стриминга")}</dt>
          <dd>
            TCP {n.tcp.join(", ")}
            <br />
            UDP {n.udp.join(", ")}
          </dd>
        </div>
        <div>
          <dt>{tr("Панель владельца")}</dt>
          <dd>127.0.0.1:{n.panel_port}</dd>
        </div>
      </dl>
      {brief ? (
        <p className="hint">
          {tr("Адрес, порт, VPN и доступ из интернета меняются в режиме «Вручную».")}
        </p>
      ) : (
      <SaveForm
        label="Сохранить для перезапуска"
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
          title="IP-адрес"
          hint={n.cli.bind ? "Параметр задан при запуске" : undefined}
        >
          <select
            name="bind"
            disabled={n.cli.bind != null}
            value={bind}
            onChange={(e) => setBind(e.target.value)}
          >
            <option value="0.0.0.0">{tr("Все интерфейсы IPv4")}</option>
            <option value="::">{tr("Все интерфейсы IPv6")}</option>
            {bind !== "0.0.0.0" && bind !== "::" && missingOption(bind)}
            {options}
          </select>
        </Field>
        <Field
          title="Базовый порт"
          hint={n.cli.base ? "Параметр задан при запуске" : undefined}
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
          title="Адрес VPN"
          hint="Выберите локальный адрес WireGuard или Tailscale. Этот же адрес укажите в Moonlight."
        >
          <select
            name="vpn"
            disabled={ipv6}
            value={ipv6 ? "" : vpn}
            onChange={(e) => setVpn(e.target.value)}
          >
            <option value="">{tr("Выключено")}</option>
            {!ipv6 && missingOption(vpn)}
            {options.filter((i) => !isIpv6(i.props.value) && !String(i.props.value).startsWith("127."))}
          </select>
        </Field>
        <Check
          label="Прямой стрим из интернета"
          checked={direct}
          onChange={(e) => {
            setDirect(e.target.checked);
            if (!e.target.checked) setUpnp(false);
          }}
        />
        <Check
          label="Автоматический проброс портов (UPnP)"
          checked={!ipv6 && upnp}
          disabled={ipv6 || !direct}
          onChange={(e) => setUpnp(e.target.checked)}
        />
        <small>{tr("Применяется после перезапуска хоста.")}</small>
      </SaveForm>
      )}
      {n.pending && (
        <output>{tr("Настройки сохранены для перезапуска")}</output>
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
      <h3>{tr("Управление через HTTPS")}</h3>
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
        label="Включить"
        submit={(d) =>
          post("/admin/config", {
            address: str(d, "address"),
            password: str(d, "password"),
          })
        }
      >
        <Field title="Сетевой адрес панели">
          <select
            required
            name="address"
            defaultValue={admin.address?.split(":")[0] ?? ""}
          >
            <option value="" disabled>
              {tr("Адрес IPv4")}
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
        <Field title="Пароль владельца">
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
          {tr("Отключить")}
        </button>
      )}
    </section>
  );
}
