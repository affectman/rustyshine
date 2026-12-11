//! SCM owner panel request handling and the local owner tray process.
use super::{
    PipeKind, accept_pipe, connect_retry, console::console_capabilities, current_owner_panel,
    native, receive, send,
};
use crate::platform::windows::{display, tray};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    os::windows::io::AsHandle,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum ManagementRequest {
    Bootstrap {
        bootstrap: Bootstrap,
    },
    Listener {
        listener: Option<std::net::SocketAddr>,
    },
    Api {
        path: String,
        body: Option<serde_json::Value>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Bootstrap {
    Network,
}

#[derive(Serialize, Deserialize)]
struct NetworkInfo {
    instance: uuid::Uuid,
    vpn: Option<std::net::Ipv4Addr>,
}

/// The public instance id lets the tray reuse its private owner link across lock/unlock.
/// Older links made from a service-provided token are never imported.
fn owner_access(dir: &std::path::Path, instance: uuid::Uuid) -> Result<String> {
    #[derive(Serialize, Deserialize)]
    struct OwnerLink {
        instance: uuid::Uuid,
        access: uuid::Uuid,
    }
    let path = dir.join("service-owner-link.json");
    match std::fs::read(&path) {
        Ok(bytes) => {
            let saved: OwnerLink = serde_json::from_slice(&bytes)?;
            if saved.instance == instance {
                return Ok(saved.access.simple().to_string());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    let link = OwnerLink {
        instance,
        access: uuid::Uuid::new_v4(),
    };
    crate::settings::save_json(&path, &link)?;
    Ok(link.access.simple().to_string())
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ManagementFailureKind {
    DraftConflict,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
enum ManagementFailure {
    Structured { kind: ManagementFailureKind },
    Field(crate::settings::SettingFieldError),
    Message(String),
}

impl From<anyhow::Error> for ManagementFailure {
    fn from(error: anyhow::Error) -> Self {
        if error.is::<crate::panel::api::DraftConflict>() {
            Self::Structured {
                kind: ManagementFailureKind::DraftConflict,
            }
        } else {
            match error.downcast::<crate::settings::SettingFieldError>() {
                Ok(field) => Self::Field(field),
                Err(error) => Self::Message(format!("{error:#}")),
            }
        }
    }
}

impl From<ManagementFailure> for anyhow::Error {
    fn from(error: ManagementFailure) -> Self {
        match error {
            ManagementFailure::Structured {
                kind: ManagementFailureKind::DraftConflict,
            } => crate::panel::api::DraftConflict.into(),
            ManagementFailure::Field(field) => field.into(),
            ManagementFailure::Message(message) => Self::msg(message),
        }
    }
}

fn request(request: &ManagementRequest) -> Result<serde_json::Value> {
    let mut file = connect_retry(0, PipeKind::Panel)?;
    send(&mut file, request)?;
    let reply: std::result::Result<serde_json::Value, ManagementFailure> = receive(&mut file)?;
    reply.map_err(Into::into)
}

pub fn management(panel: crate::panel::Panel, stop: &AtomicBool) {
    let network = NetworkInfo {
        instance: uuid::Uuid::new_v4(),
        vpn: panel.network.lock().unwrap().vpn(),
    };
    while !stop.load(Ordering::Acquire) {
        let Ok(mut file) = accept_pipe(PipeKind::Panel) else {
            thread::sleep(Duration::from_millis(50));
            continue;
        };
        let result = (|| -> Result<_> {
            let request: ManagementRequest = receive(&mut file)?;
            ensure!(
                native::panel_client(file.as_handle()),
                "The owner's session ended"
            );
            match request {
                ManagementRequest::Bootstrap {
                    bootstrap: Bootstrap::Network,
                } => Ok(serde_json::to_value(&network)?),
                ManagementRequest::Listener { listener } => {
                    panel
                        .engine
                        .set_panel_authority(listener.map(|a| a.to_string()));
                    Ok(serde_json::Value::Null)
                }
                ManagementRequest::Api { path, body } => {
                    panel.api(&path, body, console_capabilities)
                }
            }
        })()
        .map_err(ManagementFailure::from);
        if send(&mut file, &result).is_ok() {
            let _ = file.flush();
        }
    }
}
/// The session of the console owner, as the broker and the access settings see it.
struct ConsoleOwner;

impl crate::panel::http::OwnerSession for ConsoleOwner {
    fn holds_panel(&self) -> bool {
        current_owner_panel()
    }
    fn at_desktop(&self) -> bool {
        super::owner_desktop()
    }
    fn input_access(&self) -> serde_json::Value {
        serde_json::json!(super::session_access())
    }
    fn request_input_access(&self, request: serde_json::Value) -> Result<()> {
        super::request_session_access(request)
    }
    fn autostart(&self) -> Option<bool> {
        crate::platform::windows::setup::autostart()
    }
    fn set_autostart(&self, enabled: bool) -> Result<()> {
        crate::platform::windows::setup::set_autostart(enabled)
    }
    fn elevated_game_approved(&self, app: i32, command: &str) -> bool {
        super::native::elevated_game_approved(app, command)
    }
    fn approve_elevated_game(&self, app: i32, command: &str) -> Result<()> {
        super::access::request_elevated_game(app, command)
    }
}

pub fn panel_port() -> Result<u16> {
    let path = std::env::current_exe()?
        .parent()
        .context("Installation directory")?
        .join("owner/panel-port");
    Ok(std::fs::read_to_string(path)?.trim().parse()?)
}
pub fn user_panel() -> Result<()> {
    // The broker publishes the child's identity immediately after starting it.
    let start = Instant::now();
    while !current_owner_panel() {
        ensure!(
            start.elapsed() < Duration::from_secs(3),
            "This panel process is not registered with the Rustyshine service"
        );
        thread::sleep(Duration::from_millis(50));
    }
    let port = panel_port()?;
    let network: NetworkInfo = serde_json::from_value(request(&ManagementRequest::Bootstrap {
        bootstrap: Bootstrap::Network,
    })?)?;
    let server = crate::panel::PanelListener::bind(std::net::Ipv4Addr::LOCALHOST, port, None)?;
    let stop = Arc::new(AtomicBool::new(false));
    let dir = dirs::data_local_dir()
        .context("LocalAppData")?
        .join("Rustyshine");
    let dir = crate::panel::owner::prepare(&dir, true)?;
    let access_key = owner_access(&dir, network.instance)?;
    let url = crate::panel::owner::publish(&dir, "service-panel-url", port, &access_key)?;
    let tray = tray::Tray::with_url(url, stop.clone())?;
    crate::panel::PanelHttp::for_service_owner(
        dir,
        port,
        access_key,
        network.vpn,
        Box::new(ConsoleOwner),
    )
    .run(
        server,
        stop.clone(),
        |path, body| {
            let value = request(&ManagementRequest::Api {
                path: path.into(),
                body,
            })?;
            if path == "/restore" {
                if display::local_console() {
                    display::wait_for_recovery()?;
                } else {
                    display::recover()?;
                }
            }
            Ok(value)
        },
        |listener| {
            if let Err(e) = request(&ManagementRequest::Listener { listener }) {
                tracing::debug!("Could not update the panel address: {e:#}");
            }
        },
    );
    let exit = tray.exit_chosen();
    // The icon goes at once, before the services take their time to stop.
    drop(tray);
    if exit {
        // «Выход» stops Rustyshine until the Start menu, the next sign-in or the next
        // start of Windows. Stopping the console service ends this process too.
        if let Err(error) = crate::platform::windows::setup::stop_services_as_owner() {
            let failed = if crate::platform::windows::russian_interface() {
                "Не удалось остановить Rustyshine."
            } else {
                "Could not stop Rustyshine."
            };
            crate::platform::windows::setup::tell(
                "Rustyshine",
                &format!("{failed}\n\n{error:#}"),
                true,
            );
            // An error brings the icon back: Rustyshine is still running.
            return Err(error.context("Stopping Rustyshine from the tray"));
        }
        return Ok(());
    }
    // A clean exit tells the broker that the owner explicitly dismissed the tray.
    ensure!(stop.load(Ordering::Acquire), "The owner's session ended");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_link_survives_tray_restarts_and_rotates_for_a_new_service() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let network = NetworkInfo {
            instance: uuid::Uuid::new_v4(),
            vpn: None,
        };
        let key = owner_access(dir.path(), network.instance)?;
        assert_eq!(owner_access(dir.path(), network.instance)?, key);
        let public = serde_json::to_value(&network)?;
        assert_eq!(public.as_object().unwrap().len(), 2);
        assert!(!public.to_string().contains(&key));
        assert_ne!(owner_access(dir.path(), uuid::Uuid::new_v4())?, key);
        Ok(())
    }

    #[test]
    fn draft_conflict_survives_the_service_panel_ipc_boundary() -> Result<()> {
        let original =
            ManagementFailure::from(anyhow::Error::from(crate::panel::api::DraftConflict));
        let bytes = serde_json::to_vec(&original)?;
        let decoded: ManagementFailure = serde_json::from_slice(&bytes)?;
        assert!(anyhow::Error::from(decoded).is::<crate::panel::api::DraftConflict>());
        let previous: ManagementFailure = serde_json::from_str(r#""Old service diagnostic""#)?;
        assert_eq!(
            anyhow::Error::from(previous).to_string(),
            "Old service diagnostic"
        );
        assert_eq!(
            serde_json::to_value(ManagementFailure::Message("old client".into()))?,
            "old client"
        );
        Ok(())
    }

    #[test]
    fn profile_field_error_survives_the_service_panel_ipc_boundary() -> Result<()> {
        let field =
            crate::settings::SettingFieldError::new("nvenc.preset", "Пресет NVENC недоступен");
        let original = ManagementFailure::from(anyhow::Error::from(field));
        let bytes = serde_json::to_vec(&original)?;
        let decoded: ManagementFailure = serde_json::from_slice(&bytes)?;
        let error =
            anyhow::Error::from(decoded).downcast::<crate::settings::SettingFieldError>()?;
        assert_eq!(error.field, "nvenc.preset");
        assert_eq!(error.message, "Пресет NVENC недоступен");
        Ok(())
    }

    #[test]
    fn arbitrary_http_routes_and_json_null_are_not_ipc_bootstrap() -> Result<()> {
        let api = ManagementRequest::Api {
            path: "/panel-credentials".into(),
            body: Some(serde_json::Value::Null),
        };
        let encoded = serde_json::to_vec(&api)?;
        assert!(matches!(
            serde_json::from_slice::<ManagementRequest>(&encoded)?,
            ManagementRequest::Api { path, .. } if path == "/panel-credentials"
        ));
        Ok(())
    }
}
