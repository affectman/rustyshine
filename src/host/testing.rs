//! Shared by the tests of the host and of the panel.
use super::network::{Network, NetworkState, Overrides};
use crate::settings::{Settings, save_json};
use anyhow::{Context, Result};
use rustyshine_protocol::{config::Config, seam::VideoFormat, server::ProtocolServer};
use std::{
    net::Ipv4Addr,
    path::Path,
    sync::{Arc, Mutex},
};

/// A GameStream engine on a free loopback port range, with its profile in `dir`.
///
/// Tests run in parallel and each engine takes 27 ports. Ranges are handed out one at
/// a time and never twice, below the ranges the other tests of the crate pick from.
pub(crate) fn loopback_engine(dir: &Path) -> Result<(NetworkState, Arc<ProtocolServer>)> {
    static NEXT_BASE: Mutex<u16> = Mutex::new(10_100);
    let mut next = NEXT_BASE.lock().unwrap_or_else(|e| e.into_inner());
    let mut last_error = None;
    for _ in 0..40 {
        let range = Network {
            bind: Ipv4Addr::LOCALHOST.into(),
            base: *next,
            ..Default::default()
        };
        *next += 50;
        if range.check_ports(None, None).is_err() {
            continue;
        }
        save_json(
            &dir.join("network.json"),
            &serde_json::json!({"confirmed": range, "pending": null}),
        )?;
        let opened = NetworkState::open(dir, Overrides::default(), None, |active| {
            ProtocolServer::start_with_network(
                Config {
                    name: "Rustyshine".into(),
                    address: active.bind,
                    base: active.base,
                    dir: dir.into(),
                    applications: Settings::default().apps(),
                },
                |_| vec![VideoFormat::H264],
                || false,
                |_| Ok(()),
                |_| {},
                None,
                false,
            )
        });
        match opened {
            Ok((network, engine)) => return Ok((network, Arc::new(engine))),
            // Another process took a port between the check and the start.
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("no range passed the port check")))
        .context("No available port range")
}
