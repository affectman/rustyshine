//! The receipt of a run: what was done, when, and how it ended.
use super::*;

pub(super) fn report_receipt(layout: &Layout, receipt: &Value) -> Result<()> {
    let name = format!(
        "release-{}.json",
        receipt["id"].as_str().unwrap_or_default()
    );
    let path = layout.install.join(name);
    if receipt["status"] == "installed" {
        let message = format!(
            "Rustyshine обновлён до {}. Права администратора не понадобились.\n\nКвитанция: {}",
            receipt["version"].as_str().unwrap_or(VERSION),
            path.display()
        );
        println!("{message}");
        win::tell(TITLE, &message, false);
        Ok(())
    } else {
        let error = receipt["error"].as_str().unwrap_or("неизвестная ошибка");
        let rollback = receipt["rollback"]
            .as_str()
            .map(|_| "\nПрежняя версия восстановлена.")
            .unwrap_or_default();
        let message = format!(
            "Обновление не выполнено: {error}{rollback}\n\nКвитанция: {}",
            path.display()
        );
        win::tell(TITLE, &message, true);
        bail!("{message}")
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
}
