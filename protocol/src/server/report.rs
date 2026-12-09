//! Session reports a paired Rustylight device hands over after it played:
//! `POST /rustylight/report/v1` on the HTTPS port, one JSON Lines report per request.
//! The host keeps them with its logs, so the diagnostics archive carries what the device
//! saw next to what the host did. A television has no file manager to send them from.
use super::*;

pub(super) const ROUTE: &str = "/rustylight/report/v1";
/// The largest report the host takes. A sample a second makes about a megabyte an hour.
pub(super) const REPORT_LIMIT: usize = 8 * 1024 * 1024;
/// A whole report over a slow Wi-Fi link.
pub(super) const REPORT_TIME: Duration = Duration::from_secs(60);

pub(super) type ReportHandler = dyn Fn(&str, &[u8]) -> Result<()> + Send + Sync;

/// Whether these bytes are a session report: UTF-8 JSON Lines, an object on every line,
/// the first one its header. Anything else is not written to the host's disk.
pub(super) fn validate(report: &[u8]) -> Result<()> {
    let text = std::str::from_utf8(report).context("the session report is not UTF-8 text")?;
    let mut records = text.lines().filter(|line| !line.trim().is_empty());
    let header: serde_json::Value =
        serde_json::from_str(records.next().context("the session report is empty")?)
            .context("the session report header is not JSON")?;
    ensure!(
        header.get("type").and_then(serde_json::Value::as_str) == Some("header"),
        "the session report does not start with its header"
    );
    for (index, line) in records.enumerate() {
        let record: serde_json::Value = serde_json::from_str(line)
            .with_context(|| format!("line {} of the session report is not JSON", index + 2))?;
        ensure!(
            record.is_object(),
            "line {} of the session report is not a JSON object",
            index + 2
        );
    }
    Ok(())
}

impl State {
    /// Take one report and answer in the GameStream envelope, as the other routes do.
    pub(super) fn receive_report(
        self: &Arc<Self>,
        io: &mut (impl Read + Write),
        head: RequestHead,
        cert: Option<&str>,
        peer: IpAddr,
    ) -> Result<()> {
        let owner = cert.filter(|fp| self.identity.trusted(fp));
        let result = self.take_report(io, head, owner);
        match result {
            Ok(()) => wire::http_xml(io, 200, "<report>1</report>", "OK"),
            Err(error) => {
                let message = error.to_string();
                if let Some(suppressed) = self.refusals.admit(peer, ROUTE, Instant::now()) {
                    tracing::warn!(
                        route = ROUTE,
                        %peer,
                        reason = %message,
                        suppressed,
                        "GameStream request refused"
                    );
                }
                wire::http_xml(io, if owner.is_none() { 401 } else { 400 }, "", &message)
            }
        }
    }

    fn take_report(
        &self,
        io: &mut impl Read,
        head: RequestHead,
        owner: Option<&str>,
    ) -> Result<()> {
        ensure!(
            matches!(head.request.version.as_str(), "HTTP/1.0" | "HTTP/1.1")
                && head.request.method == "POST",
            "expected HTTP POST"
        );
        let owner = owner.context("pair this client first")?;
        ensure!(
            !self.stopped.load(Ordering::Acquire),
            "the host is stopping"
        );
        ensure!(
            self.offered_extensions(owner) & crate::extensions::CLIENT_REPORTS != 0,
            "this host does not take session reports"
        );
        let handler = self
            .report
            .read()
            .unwrap()
            .clone()
            .context("this host cannot keep session reports")?;
        // Refused before a byte of the body is read: the connection closes after the answer.
        ensure!(
            head.length <= REPORT_LIMIT,
            "the session report is larger than {} MiB",
            REPORT_LIMIT / (1024 * 1024)
        );
        let request = head.complete_within(io, REPORT_LIMIT, REPORT_TIME)?;
        validate(&request.body)?;
        handler(owner, &request.body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_is_json_lines_that_start_with_the_header() {
        let header = br#"{"type":"header","schema_version":1}"#;
        validate(header).unwrap();
        validate(b"{\"type\":\"header\"}\r\n{\"type\":\"sample\"}\n\n{\"type\":\"summary\"}\n")
            .unwrap();
        for (report, why) in [
            (&b""[..], "empty"),
            (b"\n\n", "only blank lines"),
            (b"{\"type\":\"sample\"}\n", "no header first"),
            (
                b"{\"type\":\"header\"}\nnot json\n",
                "a line that is not JSON",
            ),
            (
                b"{\"type\":\"header\"}\n[1,2]\n",
                "a line that is not an object",
            ),
            (b"\xff\xfe{}", "not UTF-8"),
            (b"[\"type\",\"header\"]", "a header that is not an object"),
        ] {
            assert!(validate(report).is_err(), "{why}");
        }
    }
}
