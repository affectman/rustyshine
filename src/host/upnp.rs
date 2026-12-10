use super::network::Network;
use anyhow::{Context, Result, ensure};
use igd_next::{
    Gateway, GetGenericPortMappingEntryError, PortMappingEntry, PortMappingProtocol as Protocol,
    SearchOptions,
};
use std::{
    net::{IpAddr, SocketAddr, UdpSocket},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const LEASE_SECONDS: u32 = 600;
const REFRESH_INTERVAL: Duration = Duration::from_secs((LEASE_SECONDS / 2) as u64);

fn lease_owner(host_id: &str) -> Result<String> {
    let id = Uuid::parse_str(host_id).context("Invalid host UUID")?;
    Ok(format!("Rustyshine-{}", id.simple()))
}

fn renewal_wait(started: Instant, completed: Instant) -> Duration {
    (started + REFRESH_INTERVAL).saturating_duration_since(completed)
}

pub struct Forwarding {
    stop: Option<mpsc::Sender<()>>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Forwarding {
    pub fn start(
        network: Network,
        status: Arc<Mutex<Option<String>>>,
        host_id: String,
    ) -> Option<Self> {
        if !network.upnp {
            return None;
        }
        let owner = match lease_owner(&host_id) {
            Ok(owner) => owner,
            Err(error) => {
                *status.lock().unwrap() = Some(format!("UPnP: {error:#}"));
                return None;
            }
        };
        let (stop, rx) = mpsc::channel();
        let worker = crate::platform::spawn_named("upnp", move || {
            loop {
                let result = manage(network, &owner, &rx, &status);
                if let Err(e) = result {
                    *status.lock().unwrap() = Some(format!("UPnP: {e:#}"));
                } else {
                    break;
                }
                if !matches!(
                    rx.recv_timeout(Duration::from_secs(30)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    break;
                }
            }
        });
        Some(Self {
            stop: Some(stop),
            worker: Some(worker),
        })
    }
}
impl Drop for Forwarding {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
fn entries(g: &Gateway) -> Result<Vec<PortMappingEntry>> {
    let mut entries = Vec::new();
    for i in 0..4096 {
        match g.get_generic_port_mapping_entry(i) {
            Ok(row) => entries.push(row),
            Err(GetGenericPortMappingEntryError::SpecifiedArrayIndexInvalid) => return Ok(entries),
            Err(e) => return Err(e.into()),
        }
    }
    anyhow::bail!("Gateway mapping table exceeds limit")
}

fn owned_lease(row: &PortMappingEntry, local: IpAddr, owner: &str) -> bool {
    row.port_mapping_description == owner
        && row.internal_client == local.to_string()
        && row.internal_port == row.external_port
}

struct Leases {
    gateway: Gateway,
    local: IpAddr,
    owner: String,
    ports: Vec<(Protocol, u16)>,
}
impl Leases {
    fn refresh(&mut self, network: Network) -> Result<()> {
        let existing = entries(&self.gateway)?;
        for (protocol, port) in network
            .tcp()
            .map(|p| (Protocol::TCP, p))
            .into_iter()
            .chain(network.udp().map(|p| (Protocol::UDP, p)))
        {
            ensure!(
                !existing.iter().any(|r| r.external_port == port
                    && r.protocol == protocol
                    && !owned_lease(r, self.local, &self.owner)),
                "Router port {port} already in use"
            );
            self.gateway.add_port(
                protocol,
                port,
                SocketAddr::new(self.local, port),
                LEASE_SECONDS,
                &self.owner,
            )?;
            if !self.ports.contains(&(protocol, port)) {
                self.ports.push((protocol, port));
            }
        }
        Ok(())
    }
}
impl Drop for Leases {
    fn drop(&mut self) {
        if let Ok(rows) = entries(&self.gateway) {
            for row in rows {
                if owned_lease(&row, self.local, &self.owner)
                    && self.ports.contains(&(row.protocol, row.external_port))
                {
                    let _ = self.gateway.remove_port(row.protocol, row.external_port);
                }
            }
        }
    }
}
fn manage(
    network: Network,
    owner: &str,
    rx: &mpsc::Receiver<()>,
    status: &Mutex<Option<String>>,
) -> Result<()> {
    let mut search = SearchOptions::default();
    search.bind_addr = SocketAddr::new(network.bind, 0);
    search.timeout = Some(Duration::from_secs(3));
    let gateway = igd_next::search_gateway(search)?;
    let socket = UdpSocket::bind((network.bind, 0))?;
    socket.connect(gateway.addr)?;
    let local = socket.local_addr()?.ip();
    let external = gateway.get_external_ip()?;
    if let IpAddr::V4(ip) = external {
        ensure!(
            !ip.is_private() && !(u32::from(ip) >> 22 == 0x191),
            "Router has no public IPv4 address. Connect through VPN"
        );
    }
    let mut mappings = Leases {
        gateway,
        local,
        owner: owner.to_owned(),
        ports: Vec::new(),
    };
    loop {
        // Count gateway enumeration and all AddPortMapping calls in this window.
        let started = Instant::now();
        mappings.refresh(network)?;
        *status.lock().unwrap() = Some(format!("UPnP · {external}:{}", network.base));
        if !matches!(
            rx.recv_timeout(renewal_wait(started, Instant::now())),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lease_description_depends_only_on_host_identity() {
        let hyphenated = "4f758d26-a684-49fd-9377-7659c51ea14a";
        let simple = "4f758d26a68449fd93777659c51ea14a";
        let owner = lease_owner(hyphenated).unwrap();
        assert_eq!(owner, format!("Rustyshine-{simple}"));
        assert_eq!(lease_owner(simple).unwrap(), owner);
        assert_ne!(
            lease_owner("28182e07-e23c-435a-92b2-cc631bb2fb2e").unwrap(),
            owner
        );
        assert!(lease_owner("<untrusted>").is_err());
    }

    #[test]
    fn previous_lease_is_reusable_only_for_the_same_owner_and_endpoint() {
        let local: IpAddr = "192.0.2.1".parse().unwrap();
        let owner = lease_owner("4f758d26-a684-49fd-9377-7659c51ea14a").unwrap();
        let mut row = PortMappingEntry {
            remote_host: String::new(),
            external_port: 47989,
            protocol: Protocol::TCP,
            internal_port: 47989,
            internal_client: local.to_string(),
            enabled: true,
            port_mapping_description: owner.clone(),
            lease_duration: LEASE_SECONDS,
        };
        assert!(owned_lease(&row, local, &owner));
        assert!(!owned_lease(&row, local, "another host"));
        assert!(!owned_lease(&row, "192.0.2.2".parse().unwrap(), &owner));
        row.internal_port = 47990;
        assert!(!owned_lease(&row, local, &owner));
    }

    #[test]
    fn refresh_work_counts_toward_the_renewal_interval() {
        let started = Instant::now();
        let completed = started + Duration::from_secs(42);
        assert_eq!(renewal_wait(started, completed), Duration::from_secs(258));
        assert_eq!(
            renewal_wait(started, started + Duration::from_secs(310)),
            Duration::ZERO
        );
        assert!(renewal_wait(started, started) < Duration::from_secs(LEASE_SECONDS.into()));
    }
}
