use serde::Serialize;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum HostStatus {
    Waiting,
    Preparing,
    Streaming {
        width: u32,
        height: u32,
        fps: u32,
        codec: String,
    },
    AudioWarning {
        detail: String,
    },
    RestoringDisplays {
        detail: String,
    },
    LaunchFailed {
        detail: String,
    },
    CaptureInterrupted {
        detail: String,
    },
    Moving,
    Reconnecting,
}

impl HostStatus {
    pub(crate) fn retry_restore(&mut self, result: anyhow::Result<()>) {
        match result {
            Ok(()) if matches!(self, Self::RestoringDisplays { .. }) => *self = Self::Waiting,
            Err(error) => {
                *self = Self::RestoringDisplays {
                    detail: format!("{error:#}"),
                };
            }
            Ok(()) => {}
        }
    }

    pub(crate) fn stopped(&mut self, result: anyhow::Result<()>) {
        match result {
            Err(error) => {
                *self = Self::RestoringDisplays {
                    detail: format!("{error:#}"),
                };
            }
            Ok(())
                if !matches!(
                    self,
                    Self::LaunchFailed { .. } | Self::CaptureInterrupted { .. }
                ) =>
            {
                *self = Self::Waiting;
            }
            Ok(()) => {}
        }
    }
}

impl fmt::Display for HostStatus {
    // The public `status` string stays in Russian for existing clients.
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Waiting => out.write_str("Ожидание подключения"),
            Self::Preparing => out.write_str("Подготовка экрана и звука"),
            Self::Streaming {
                width,
                height,
                fps,
                codec,
            } => {
                write!(out, "Трансляция {width}×{height} · {fps} FPS · {codec}")
            }
            Self::AudioWarning { detail } => write!(out, "Звук: {detail}"),
            Self::RestoringDisplays { detail } => write!(out, "Восстановление экранов: {detail}"),
            Self::LaunchFailed { detail } => write!(out, "Ошибка запуска: {detail}"),
            Self::CaptureInterrupted { detail } => write!(out, "Захват прерван: {detail}"),
            Self::Moving => out.write_str("Сеанс переходит на другое устройство"),
            Self::Reconnecting => {
                out.write_str("Соединение прервано. Ожидание клиента до 60 секунд")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::HostStatus;
    use serde_json::json;

    #[test]
    fn stopped_preserves_capture_and_launch_failures() {
        let mut capture = HostStatus::CaptureInterrupted {
            detail: "device lost".into(),
        };
        capture.stopped(Ok(()));
        assert_eq!(capture.to_string(), "Захват прерван: device lost");
        let mut launch = HostStatus::LaunchFailed {
            detail: "invalid mode".into(),
        };
        launch.stopped(Ok(()));
        assert_eq!(launch.to_string(), "Ошибка запуска: invalid mode");
        let mut warning = HostStatus::AudioWarning {
            detail: "Ошибка запуска: device lost".into(),
        };
        warning.stopped(Ok(()));
        assert_eq!(warning, HostStatus::Waiting);
    }

    #[test]
    fn display_recovery_transitions_only_its_own_status() {
        let mut status = HostStatus::LaunchFailed {
            detail: "invalid mode".into(),
        };
        status.retry_restore(Ok(()));
        assert!(matches!(status, HostStatus::LaunchFailed { .. }));
        status.stopped(Err(anyhow::anyhow!("screen blocked")));
        assert_eq!(status.to_string(), "Восстановление экранов: screen blocked");
        status.retry_restore(Ok(()));
        assert_eq!(status, HostStatus::Waiting);
    }

    #[test]
    fn structured_streaming_status_keeps_legacy_russian_message() {
        let status = HostStatus::Streaming {
            width: 1920,
            height: 1080,
            fps: 60,
            codec: "H264".into(),
        };
        assert_eq!(status.to_string(), "Трансляция 1920×1080 · 60 FPS · H264");
        assert_eq!(
            serde_json::to_value(status).unwrap(),
            json!({
                "kind": "streaming", "width": 1920, "height": 1080, "fps": 60, "codec": "H264"
            })
        );
    }
}
