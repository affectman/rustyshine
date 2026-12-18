//! What the tray tells the owner about: a device connected to the stream, or a device
//! asks to pair and waits for its PIN. The tray polls the local panel's `/notices`,
//! the same way in the portable host and under the services.
use super::super::local_panel;
use serde::Deserialize;
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(super) struct Notices {
    #[serde(default)]
    session: Session,
    #[serde(default)]
    pairing: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
struct Session {
    active: bool,
    device: String,
    application: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Announcement {
    pub title: String,
    pub text: String,
}

/// What changed since the previous poll and is worth a notification, in the language of
/// the Windows interface, like the tray menu: Russian on a Russian Windows, English
/// everywhere else.
pub(super) fn announcements(
    previous: &Notices,
    next: &Notices,
    russian: bool,
) -> Vec<Announcement> {
    let mut news = Vec::new();
    let session = &next.session;
    if session.active && (!previous.session.active || previous.session.device != session.device) {
        let device = &session.device;
        let application = &session.application;
        news.push(if russian {
            Announcement {
                title: format!("Подключено устройство «{device}»"),
                text: if application.is_empty() {
                    "Трансляция началась".into()
                } else {
                    format!("Трансляция: {application}")
                },
            }
        } else {
            Announcement {
                title: format!("“{device}” connected"),
                text: if application.is_empty() {
                    "The stream has started".into()
                } else {
                    format!("Streaming: {application}")
                },
            }
        });
    }
    if let Some(label) = &next.pairing
        && previous.pairing.as_ref() != Some(label)
    {
        news.push(if russian {
            Announcement {
                title: "Запрос сопряжения".into(),
                text: format!(
                    "{label} ждёт PIN. Если это не ваше устройство, отклоните запрос в панели."
                ),
            }
        } else {
            Announcement {
                title: "Pairing request".into(),
                text: format!(
                    "{label} is waiting for a PIN. If it is not your device, decline the request in the panel."
                ),
            }
        });
    }
    news
}

pub(super) fn fetch(port: u16, key: &str) -> Option<Notices> {
    let body = local_panel::get(port, key, "/notices", 64 * 1024, Duration::from_secs(3))?;
    serde_json::from_str(&body).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notices(active: bool, device: &str, pairing: Option<&str>) -> Notices {
        Notices {
            session: Session {
                active,
                device: device.into(),
                application: "Desktop".into(),
            },
            pairing: pairing.map(Into::into),
        }
    }

    #[test]
    fn only_new_connections_and_new_pairing_requests_are_announced() {
        let idle = notices(false, "", None);
        let mac = notices(true, "MacBook", None);
        let news = announcements(&idle, &mac, true);
        assert_eq!(news.len(), 1);
        assert_eq!(news[0].title, "Подключено устройство «MacBook»");
        assert_eq!(news[0].text, "Трансляция: Desktop");
        // Nothing new while the same device streams, nor when it leaves.
        assert!(announcements(&mac, &mac, true).is_empty());
        assert!(announcements(&mac, &idle, true).is_empty());
        // A takeover by another device is a new connection.
        assert_eq!(
            announcements(&mac, &notices(true, "TV", None), true).len(),
            1
        );

        let asking = notices(false, "", Some("192.0.2.50 · 0a1b2c3d"));
        let news = announcements(&idle, &asking, true);
        assert_eq!(news[0].title, "Запрос сопряжения");
        assert!(news[0].text.starts_with("192.0.2.50 · 0a1b2c3d ждёт PIN"));
        assert!(announcements(&asking, &asking, true).is_empty());
    }

    #[test]
    fn an_english_windows_hears_the_same_news_in_english() {
        let idle = notices(false, "", None);
        let news = announcements(&idle, &notices(true, "MacBook", None), false);
        assert_eq!(news[0].title, "“MacBook” connected");
        assert_eq!(news[0].text, "Streaming: Desktop");
        let news = announcements(
            &idle,
            &notices(false, "", Some("192.0.2.50 · 0a1b2c3d")),
            false,
        );
        assert_eq!(news[0].title, "Pairing request");
        assert!(
            news[0]
                .text
                .starts_with("192.0.2.50 · 0a1b2c3d is waiting for a PIN")
        );
        for item in &news {
            assert!(
                !item
                    .text
                    .chars()
                    .any(|c| ('\u{400}'..='\u{4ff}').contains(&c))
            );
        }
    }

    #[test]
    fn the_tray_reads_notices_from_the_local_panel() -> anyhow::Result<()> {
        use std::net::Ipv4Addr;
        use std::sync::{Arc, atomic::AtomicBool};
        let dir = tempfile::tempdir()?;
        let port = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
            .local_addr()?
            .port();
        let listener = crate::panel::PanelListener::bind(Ipv4Addr::LOCALHOST, port, None)?;
        let stop = Arc::new(AtomicBool::new(false));
        let server = std::thread::spawn({
            let stop = stop.clone();
            let dir = dir.path().to_owned();
            move || {
                crate::panel::PanelHttp::for_test(&dir, port).run(
                    listener,
                    stop,
                    |path, _| {
                        anyhow::ensure!(path == "/notices", "unexpected {path}");
                        Ok(serde_json::json!({
                            "session": {"active": true, "device": "MacBook", "application": "Desktop"},
                            "pairing": "192.0.2.7 · 0a1b2c3d",
                        }))
                    },
                    |_| {},
                )
            }
        });
        let read = fetch(port, "owner");
        let refused = fetch(port, "stale-key");
        stop.store(true, std::sync::atomic::Ordering::Release);
        server.join().unwrap();
        let read = read.expect("the panel answers the owner link");
        assert!(read.session.active && read.session.device == "MacBook");
        assert_eq!(read.pairing.as_deref(), Some("192.0.2.7 · 0a1b2c3d"));
        assert!(refused.is_none());
        Ok(())
    }
}
