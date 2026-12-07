//! What the owner asked of this run of Setup.
use super::*;

pub(super) struct Options {
    pub(super) bind: Option<IpAddr>,
    pub(super) port: Option<u16>,
    pub(super) virtual_display: bool,
}
impl Options {
    pub(super) fn parse(args: &[String]) -> Result<Self> {
        let mut options = Self {
            bind: None,
            port: None,
            virtual_display: true,
        };
        let mut it = args.iter();
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "--gui" | "--confirmed" => {}
                "--no-virtual-display" => options.virtual_display = false,
                "--bind" => options.bind = Some(it.next().context("--bind IP")?.parse()?),
                "--port" => {
                    let port: u16 = it.next().context("--port N")?.parse()?;
                    ensure!((1029..=65514).contains(&port), "Порт: 1029–65514");
                    options.port = Some(port);
                }
                other => bail!("Неизвестный параметр установки: {other}"),
            }
        }
        Ok(options)
    }
    pub(super) fn network_args(&self) -> String {
        let mut args = String::new();
        if let Some(bind) = self.bind {
            args.push_str(&format!(" --bind {bind}"));
        }
        if let Some(port) = self.port {
            args.push_str(&format!(" --port {port}"));
        }
        args
    }
}
pub(super) fn current_user() -> Result<(String, bool)> {
    super::super::service::native::current_user()
        .map_err(|code| anyhow::anyhow!("Токен процесса: код {code}"))
}
