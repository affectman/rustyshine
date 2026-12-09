//! The receipt of a run: what was done, when, and how it ended.
use super::*;

/// How a run of Setup ended: a headline, what the owner should know, and where the
/// receipt is. The console prints all of it; a window shows the receipt under Details.
pub(super) struct Outcome {
    pub headline: String,
    pub message: String,
    pub details: String,
}
impl std::fmt::Display for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let parts = [&self.headline, &self.message, &self.details];
        let parts: Vec<_> = parts.iter().filter(|p| !p.is_empty()).collect();
        for (index, part) in parts.iter().enumerate() {
            if index > 0 {
                f.write_str("\n\n")?;
            }
            f.write_str(part)?;
        }
        Ok(())
    }
}
/// The receipt the broker left for an update without UAC.
pub(super) fn receipt_outcome(layout: &Layout, receipt: &Value) -> Result<Outcome> {
    let name = format!(
        "release-{}.json",
        receipt["id"].as_str().unwrap_or_default()
    );
    let path = layout.install.join(name);
    if receipt["status"] == "installed" {
        let version = receipt["version"].as_str().unwrap_or(VERSION);
        Ok(Outcome {
            headline: say!(
                "Rustyshine обновлён до {version}",
                "Rustyshine updated to {version}"
            ),
            message: say!(
                "Права администратора не понадобились. Сопряжения и настройки сохранены.",
                "No administrator rights were needed. Pairings and settings are kept."
            ),
            details: say!("Квитанция: {}", "Receipt: {}", path.display()),
        })
    } else {
        let error = receipt["error"].as_str().unwrap_or("unknown error");
        let rollback = receipt["rollback"]
            .as_str()
            .map(|_| "\nThe previous version is back.")
            .unwrap_or_default();
        bail!("{error}{rollback}\n\nReceipt: {}", path.display())
    }
}
pub(super) struct Receipt {
    pub(super) path: PathBuf,
    pub(super) data: serde_json::Map<String, Value>,
}
impl Receipt {
    pub(super) fn set(&mut self, key: &str, value: impl Into<Value>) {
        self.data.insert(key.into(), value.into());
    }
    pub(super) fn save(&mut self) -> Result<()> {
        self.set("finished", now());
        crate::host::settings::save_json(&self.path, &self.data)
    }
}
pub(super) fn now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    format!("unix:{secs}")
}
pub(super) fn stamp() -> String {
    uuid::Uuid::new_v4().as_u128().to_string()
}
pub(super) fn log(line: &str) {
    println!("· {line}");
    ui::note(line);
}
