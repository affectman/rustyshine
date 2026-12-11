use super::settings::save_json;
use anyhow::{Context, Result, ensure};
use rustyshine_protocol::net::{tcp_listener, udp_socket};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    net::{IpAddr, Ipv4Addr, TcpListener},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Network {
    pub bind: IpAddr,
    pub base: u16,
    pub vpn: Option<Ipv4Addr>,
    pub direct: bool,
    pub upnp: bool,
}
impl Default for Network {
    fn default() -> Self {
        Self {
            bind: Ipv4Addr::UNSPECIFIED.into(),
            base: 47989,
            vpn: None,
            direct: false,
            upnp: false,
        }
    }
}
#[derive(Clone, Default, Deserialize, Serialize)]
struct Saved {
    confirmed: Network,
    pending: Option<Network>,
}

#[derive(Clone, Copy, Default, Serialize)]
pub struct Overrides {
    pub bind: Option<IpAddr>,
    pub base: Option<u16>,
}
impl Overrides {
    fn apply(self, mut settings: Network) -> Network {
        if let Some(bind) = self.bind {
            settings.bind = bind;
            settings.vpn = settings.vpn.filter(|&vpn| settings.bind_accepts_vpn(vpn));
            settings.upnp &= bind.is_ipv4();
        }
        if let Some(base) = self.base {
            settings.base = base;
        }
        settings
    }
}
#[derive(Serialize)]
pub struct Interface {
    pub name: String,
    pub address: IpAddr,
}
pub fn interfaces() -> Vec<Interface> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|iface| {
            let address = iface.ip();
            (!matches!(address, IpAddr::V6(ip) if ip.is_unicast_link_local())
                || iface.index.is_some_and(|index| index != 0))
            .then_some(Interface {
                name: iface.name,
                address,
            })
        })
        .collect()
}
fn present(ip: IpAddr) -> bool {
    ip.is_unspecified() || interfaces().iter().any(|iface| iface.address == ip)
}
/// Wait for a specific bind address instead of widening the listener to every
/// interface. A VPN often comes up after the service at boot.
fn wait_for_address(ip: IpAddr, keep_waiting: &dyn Fn() -> bool) {
    if present(ip) || !keep_waiting() {
        return;
    }
    tracing::warn!(
        "Address {ip} is not up yet. The host waits for it and does not listen on other addresses"
    );
    let started = Instant::now();
    let mut pause = Duration::from_secs(1);
    let mut next = started + pause;
    while keep_waiting() && !present(ip) {
        if Instant::now() < next {
            thread::sleep(Duration::from_millis(250));
            continue;
        }
        pause = (pause * 2).min(Duration::from_secs(30));
        next = Instant::now() + pause;
    }
    if present(ip) {
        tracing::info!("Address {ip} appeared after {:?}", started.elapsed());
    }
}
impl Network {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1029..=65514).contains(&self.base),
            "Base port must be 1029–65514"
        );
        ensure!(!self.upnp || self.direct, "UPnP requires direct streaming");
        ensure!(
            self.bind == self.bind.to_canonical(),
            "IPv4-mapped IPv6 binding is unsupported"
        );
        ensure!(
            !self.upnp || self.bind.is_ipv4(),
            "UPnP port forwarding requires IPv4"
        );
        if let Some(vpn) = self.vpn {
            ensure!(!vpn.is_loopback(), "Select a reachable VPN interface");
            ensure!(
                self.bind_accepts_vpn(vpn),
                "Select a reachable VPN interface"
            );
        }
        Ok(())
    }
    fn bind_accepts_vpn(&self, vpn: Ipv4Addr) -> bool {
        self.bind.is_ipv4() && (self.bind.is_unspecified() || self.bind == vpn)
    }
    pub fn addresses_present(&self) -> bool {
        present(self.bind) && self.vpn.is_none_or(|vpn| present(vpn.into()))
    }
    pub fn tcp(self) -> [u16; 3] {
        [self.base - 5, self.base, self.base + 21]
    }
    pub fn udp(self) -> [u16; 3] {
        [self.base + 9, self.base + 10, self.base + 11]
    }
    pub fn check_ports(self, active: Option<Self>, fixed_panel: Option<u16>) -> Result<()> {
        self.validate()?;
        let panel = fixed_panel.unwrap_or(self.base + 1);
        ensure!(
            !self.tcp().contains(&panel),
            "Port conflicts with owner panel"
        );
        if active.is_none_or(|a| a.bind != self.bind) {
            tcp_listener(self.bind, 0).context("The selected IP address is unavailable")?;
        }
        // Running listeners already own these ports. A full bind check runs again at startup.
        let overlaps = active.filter(|a| {
            a.bind.is_ipv4() == self.bind.is_ipv4()
                && (a.bind == self.bind || a.bind.is_unspecified() || self.bind.is_unspecified())
        });
        for port in self.tcp() {
            if !overlaps.is_some_and(|a| a.tcp().contains(&port)) {
                tcp_listener(self.bind, port).with_context(|| format!("TCP {port} unavailable"))?;
            }
        }
        for port in self.udp() {
            if !overlaps.is_some_and(|a| a.udp().contains(&port)) {
                udp_socket(self.bind, port).with_context(|| format!("UDP {port} unavailable"))?;
            }
        }
        if fixed_panel.is_none() && active.is_none_or(|a| a.base + 1 != panel) {
            TcpListener::bind((Ipv4Addr::LOCALHOST, panel))
                .with_context(|| format!("The panel port is in use: {panel}"))?;
        }
        Ok(())
    }
}

pub struct NetworkState {
    path: PathBuf,
    saved: Saved,
    active: Network,
    cli: Overrides,
    fixed_panel: Option<u16>,
    warning: Option<String>,
    /// The VPN address the host still waits for before it classifies VPN peers.
    vpn_wait: Arc<Mutex<Option<Ipv4Addr>>>,
    pub forwarding: std::sync::Arc<std::sync::Mutex<Option<String>>>,
}
impl NetworkState {
    #[cfg(test)]
    pub fn open<T>(
        dir: &Path,
        cli: Overrides,
        fixed_panel: Option<u16>,
        start: impl FnMut(Network) -> Result<T>,
    ) -> Result<(Self, T)> {
        Self::open_waiting(dir, cli, fixed_panel, &|| false, start)
    }
    /// Start with the saved settings. A specific bind address that is not up yet is
    /// waited for while `keep_waiting` holds. A missing VPN interface does not block
    /// startup: the host listens on the chosen address and enables VPN
    /// classification once `follow_vpn` sees the interface.
    pub fn open_waiting<T>(
        dir: &Path,
        cli: Overrides,
        fixed_panel: Option<u16>,
        keep_waiting: &dyn Fn() -> bool,
        mut start: impl FnMut(Network) -> Result<T>,
    ) -> Result<(Self, T)> {
        let path = dir.join("network.json");
        let mut saved: Saved = match fs::read(&path) {
            Ok(bytes) => {
                let mut file: serde_json::Value = serde_json::from_slice(&bytes)?;
                let dropped = [
                    super::lenient::forget::<Network>(&mut file, &["confirmed"]),
                    super::lenient::forget::<Network>(&mut file, &["pending"]),
                ]
                .concat();
                if !dropped.is_empty() {
                    tracing::warn!(
                        "network.json was written by a newer Rustyshine; these settings have no effect: {}",
                        dropped.join(", ")
                    );
                }
                serde_json::from_value(file)?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Saved::default(),
            Err(e) => return Err(e.into()),
        };
        let mut warning = None;
        let mut deferred = None;
        let mut attempt = |cfg: Network, wait: bool| {
            let n = cli.apply(cfg);
            if wait {
                wait_for_address(n.bind, keep_waiting);
            }
            let vpn = n.vpn.filter(|&ip| present(ip.into()));
            let engine = Network { vpn, ..n };
            engine.check_ports(None, fixed_panel)?;
            let result = start(engine)?;
            deferred = n.vpn.filter(|_| vpn.is_none());
            Ok::<_, anyhow::Error>((n, result))
        };
        let (active, result) = if let Some(next) = saved.pending {
            // A staged change is tried once. If it fails, the confirmed settings start.
            match attempt(next, false) {
                Ok(opened) if opened.0 != next => {
                    warning = Some("Проверка сохранённой конфигурации отложена до запуска без переопределения сетевых параметров".into());
                    opened
                }
                Ok(opened) => {
                    saved.confirmed = next;
                    saved.pending = None;
                    save_json(&path, &saved)?;
                    opened
                }
                Err(e) => {
                    let pending_missing = !present(cli.apply(next).bind);
                    let previous = attempt(saved.confirmed, true)?;
                    warning = Some(format!("Previous network settings restored: {e:#}"));
                    // Keep a change whose address is only missing for now.
                    if cli.apply(next) == next && !pending_missing {
                        saved.pending = None;
                        save_json(&path, &saved)?;
                    }
                    previous
                }
            }
        } else {
            attempt(saved.confirmed, true)?
        };
        Ok((
            Self {
                path,
                saved,
                active,
                cli,
                fixed_panel,
                warning,
                vpn_wait: Arc::new(Mutex::new(deferred)),
                forwarding: Default::default(),
            },
            result,
        ))
    }
    /// Enable VPN classification once the interface the owner chose comes up.
    pub fn follow_vpn(&self, apply: impl Fn(Ipv4Addr) + Send + 'static) {
        let wait = self.vpn_wait.clone();
        let Some(vpn) = *wait.lock().unwrap() else {
            return;
        };
        tracing::warn!("VPN interface {vpn} is not up yet. The host waits for it");
        crate::platform::spawn_named("vpn-wait", move || {
            while !present(vpn.into()) {
                thread::sleep(Duration::from_secs(2));
            }
            apply(vpn);
            *wait.lock().unwrap() = None;
            tracing::info!("VPN interface {vpn} appeared; connections over the VPN are allowed");
        });
    }
    pub fn panel_port(&self) -> u16 {
        self.fixed_panel.unwrap_or(self.active.base + 1)
    }
    pub fn vpn(&self) -> Option<Ipv4Addr> {
        self.active.vpn
    }
    pub fn active(&self) -> Network {
        self.active
    }
    pub fn saved(&self) -> Network {
        self.saved.pending.unwrap_or(self.saved.confirmed)
    }
    pub fn view(&self) -> serde_json::Value {
        let warning = match *self.vpn_wait.lock().unwrap() {
            Some(vpn) => Some(format!(
                "VPN-интерфейс {vpn} ещё не поднят. Клиенты VPN подключатся, когда он появится."
            )),
            None => self
                .warning
                .clone()
                .or_else(|| self.forwarding.lock().unwrap().clone()),
        };
        serde_json::json!({"active":self.active, "saved":self.saved(),
            "pending":self.saved.pending.is_some(), "cli":self.cli, "interfaces":interfaces(),
            "tcp":self.active.tcp(), "udp":self.active.udp(), "panel_port":self.panel_port(),
            "warning":warning})
    }
    pub fn stage(&mut self, next: Network) -> Result<()> {
        next.validate()?;
        let applied = self.cli.apply(next);
        if applied.addresses_present() {
            applied.check_ports(Some(self.active), self.fixed_panel)?;
        }
        let mut saved = self.saved.clone();
        saved.pending = (next != saved.confirmed).then_some(next);
        save_json(&self.path, &saved)?;
        self.saved = saved;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv6Addr;

    fn available_network(first: u16) -> Result<Network> {
        available_network_on(first, Ipv4Addr::LOCALHOST.into())
    }

    fn available_network_on(first: u16, bind: IpAddr) -> Result<Network> {
        (0..100)
            .map(|_| Network {
                base: first + (uuid::Uuid::new_v4().as_u128() % 10000) as u16,
                bind,
                ..Default::default()
            })
            .find(|n| n.check_ports(None, None).is_ok())
            .context("Нет свободного диапазона портов")
    }

    #[test]
    fn temporary_bind_keeps_saved_vpn_and_forwarding_for_the_next_unoverridden_start() -> Result<()>
    {
        for bind in [Ipv6Addr::LOCALHOST.into(), Ipv4Addr::LOCALHOST.into()] {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("network.json");
            let vpn = Ipv4Addr::new(203, 0, 113, 10);
            let confirmed = Network {
                vpn: Some(vpn),
                direct: true,
                upnp: true,
                base: available_network_on(16000, bind)?.base,
                ..Default::default()
            };
            save_json(
                &path,
                &Saved {
                    confirmed,
                    pending: None,
                },
            )?;
            let cli = Overrides {
                bind: Some(bind),
                ..Default::default()
            };
            let (mut state, started) = NetworkState::open(dir.path(), cli, None, Ok)?;
            assert_eq!(started.bind, bind);
            assert_eq!(started.vpn, None);
            assert_eq!(state.active.vpn, None);
            assert_eq!(*state.vpn_wait.lock().unwrap(), None);
            assert_eq!(started.upnp, bind.is_ipv4());
            assert!(started.direct);
            assert_eq!(state.saved(), confirmed);

            let pending = Network {
                base: available_network_on(28000, bind)?.base,
                ..confirmed
            };
            state.stage(pending)?;
            let (state, restarted) = NetworkState::open(dir.path(), cli, None, Ok)?;
            assert_eq!(restarted.base, pending.base);
            assert_eq!(restarted.vpn, None);
            assert_eq!(state.saved.confirmed, confirmed);
            assert_eq!(state.saved.pending, Some(pending));
            assert_eq!(state.view()["saved"]["vpn"], vpn.to_string());
            assert_eq!(state.view()["saved"]["upnp"], true);
        }
        Ok(())
    }

    #[test]
    fn failed_pending_config_restores_last_confirmed_range() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let confirmed = available_network(16000)?;
        let pending = Network {
            base: 1028,
            ..confirmed
        };
        save_json(
            &dir.path().join("network.json"),
            &Saved {
                confirmed,
                pending: Some(pending),
            },
        )?;
        let (state, started) = NetworkState::open(dir.path(), Overrides::default(), None, Ok)?;
        assert_eq!(started, confirmed);
        assert!(state.warning.is_some());
        let persisted: Saved = serde_json::from_slice(&fs::read(&state.path)?)?;
        assert_eq!(persisted.confirmed, confirmed);
        assert!(persisted.pending.is_none());
        Ok(())
    }

    #[test]
    fn a_file_of_a_newer_version_opens_without_its_new_fields() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let confirmed = available_network(16000)?;
        let mut file = serde_json::to_value(Saved {
            confirmed,
            pending: None,
        })?;
        file["confirmed"]["future_option"] = serde_json::json!(true);
        fs::write(dir.path().join("network.json"), serde_json::to_vec(&file)?)?;
        let (_, started) = NetworkState::open(dir.path(), Overrides::default(), None, Ok)?;
        assert_eq!(started, confirmed);
        Ok(())
    }

    #[test]
    fn temporary_port_preserves_pending_and_rollback_until_verified() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let confirmed = available_network(16000)?;
        let pending = available_network(32000)?;
        let path = dir.path().join("network.json");
        save_json(
            &path,
            &Saved {
                confirmed,
                pending: Some(pending),
            },
        )?;
        let occupied = TcpListener::bind((pending.bind, pending.base))?;
        let cli = Overrides {
            base: Some(confirmed.base),
            ..Default::default()
        };
        let (state, started) = NetworkState::open(dir.path(), cli, None, Ok)?;
        assert_eq!(started, confirmed);
        assert!(state.warning.is_some());
        let persisted: Saved = serde_json::from_slice(&fs::read(&path)?)?;
        assert_eq!(persisted.confirmed, confirmed);
        assert_eq!(persisted.pending, Some(pending));
        let (mut state, started) = NetworkState::open(dir.path(), Overrides::default(), None, Ok)?;
        assert_eq!(started, confirmed);
        assert!(state.saved.pending.is_none());
        drop(occupied);
        state.stage(pending)?;
        let (state, started) = NetworkState::open(
            dir.path(),
            Overrides {
                base: Some(pending.base),
                ..cli
            },
            None,
            Ok,
        )?;
        assert_eq!(started, pending);
        assert_eq!(state.saved.confirmed, pending);
        assert!(state.saved.pending.is_none());
        Ok(())
    }

    #[test]
    fn absent_vpn_interface_starts_on_the_chosen_address_and_waits() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let base = available_network(20000)?.base;
        let vpn = Ipv4Addr::new(203, 0, 113, 10);
        let confirmed = Network {
            bind: Ipv4Addr::UNSPECIFIED.into(),
            base,
            vpn: Some(vpn),
            ..Default::default()
        };
        assert!(confirmed.validate().is_ok());
        assert!(!confirmed.addresses_present());
        save_json(
            &dir.path().join("network.json"),
            &Saved {
                confirmed,
                pending: None,
            },
        )?;
        let (state, started) = NetworkState::open(dir.path(), Overrides::default(), None, Ok)?;
        assert_eq!(started.bind, confirmed.bind);
        assert!(started.vpn.is_none(), "VPN peers are not classified yet");
        assert_eq!(state.active, confirmed);
        assert_eq!(*state.vpn_wait.lock().unwrap(), Some(vpn));
        let persisted: Saved = serde_json::from_slice(&fs::read(&state.path)?)?;
        assert_eq!(persisted.confirmed, confirmed);
        let shown = state.view()["warning"]
            .as_str()
            .context("missing warning")?
            .to_owned();
        assert!(shown.contains("ещё не поднят"));
        Ok(())
    }

    #[test]
    fn absent_bind_address_never_widens_to_every_interface() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let base = available_network(24000)?.base;
        let address = Ipv4Addr::new(203, 0, 113, 11);
        let confirmed = Network {
            bind: address.into(),
            base,
            vpn: Some(address),
            ..Default::default()
        };
        save_json(
            &dir.path().join("network.json"),
            &Saved {
                confirmed,
                pending: None,
            },
        )?;
        let mut binds = Vec::new();
        let opened = NetworkState::open(dir.path(), Overrides::default(), None, |n| {
            binds.push(n.bind);
            Ok(())
        });
        assert!(
            opened.is_err(),
            "the address is not present on this machine"
        );
        assert!(binds.is_empty(), "nothing may listen on another address");
        Ok(())
    }
}
