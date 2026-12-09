use super::{
    clipboard_tests::{client, connect, reply},
    *,
};
use crate::extensions::CLIENT_REPORTS;
use std::sync::Mutex as StdMutex;

type Kept = Arc<StdMutex<Vec<(String, Vec<u8>)>>>;

const REPORT: &[u8] =
    b"{\"type\":\"header\",\"schema_version\":1}\n{\"type\":\"sample\",\"elapsed_s\":1.0}\n";

fn reporting_host(dir: &std::path::Path) -> (ProtocolServer, Kept) {
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir, &app);
    let kept = Kept::default();
    host.set_report_handler({
        let kept = kept.clone();
        move |owner, report| {
            kept.lock()
                .unwrap()
                .push((owner.to_owned(), report.to_vec()));
            Ok(())
        }
    });
    (host, kept)
}

/// Send `body` with `method` and return the status code inside the GameStream envelope.
fn send(
    host: &ProtocolServer,
    config: &Arc<rustls::ClientConfig>,
    method: &str,
    body: &[u8],
    declared: Option<usize>,
) -> Result<String> {
    let mut client = connect(host, config)?;
    write!(
        client.get_mut(),
        "{method} /rustylight/report/v1?uniqueid=0123456789ABCDEF HTTP/1.1\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\n\r\n",
        declared.unwrap_or(body.len())
    )?;
    if declared.is_none() {
        client.get_mut().write_all(body)?;
    }
    client.get_mut().flush()?;
    let (status, reply) = reply(&mut client)?;
    ensure!(status == 200, "GameStream answers in its XML envelope");
    Ok(String::from_utf8(reply)?)
}

#[test]
fn a_paired_device_that_is_offered_reports_hands_one_over() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (host, kept) = reporting_host(dir.path());
    let (config, owner) = client(dir.path(), true)?;
    host.state.identity.trust(&owner, true)?;
    host.set_extensions(CLIENT_REPORTS);
    let reply = send(&host, &config, "POST", REPORT, None)?;
    assert!(reply.contains("status_code=\"200\""), "{reply}");
    assert!(reply.contains("<report>1</report>"), "{reply}");
    assert_eq!(*kept.lock().unwrap(), [(owner, REPORT.to_vec())]);
    Ok(())
}

#[test]
fn reports_are_refused_unless_paired_offered_and_well_formed() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (host, kept) = reporting_host(dir.path());
    let (stranger, _) = client(dir.path(), true)?;
    let (config, owner) = client(dir.path(), true)?;
    host.state.identity.trust(&owner, true)?;

    let reply = send(&host, &stranger, "POST", REPORT, None)?;
    assert!(reply.contains("status_code=\"401\""), "{reply}");

    // Paired, but the host does not offer the extension to this device.
    host.set_extensions(0);
    let reply = send(&host, &config, "POST", REPORT, None)?;
    assert!(reply.contains("does not take session reports"), "{reply}");

    host.set_extensions(CLIENT_REPORTS);
    let reply = send(&host, &config, "GET", b"", None)?;
    assert!(reply.contains("expected HTTP POST"), "{reply}");
    let reply = send(&host, &config, "POST", b"{\"type\":\"sample\"}\n", None)?;
    assert!(reply.contains("does not start with its header"), "{reply}");
    let reply = send(
        &host,
        &config,
        "POST",
        b"{\"type\":\"header\"}\nnot json\n",
        None,
    )?;
    assert!(reply.contains("line 2 of the session report"), "{reply}");
    // Too large: refused from the headers, before a byte of the body.
    let reply = send(&host, &config, "POST", b"", Some(8 * 1024 * 1024 + 1))?;
    assert!(reply.contains("larger than 8 MiB"), "{reply}");

    assert!(kept.lock().unwrap().is_empty(), "nothing refused is kept");
    Ok(())
}

#[test]
fn a_host_that_keeps_no_reports_says_so() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    let (config, owner) = client(dir.path(), true)?;
    host.state.identity.trust(&owner, true)?;
    host.set_extensions(CLIENT_REPORTS);
    let reply = send(&host, &config, "POST", REPORT, None)?;
    assert!(reply.contains("cannot keep session reports"), "{reply}");
    Ok(())
}

#[test]
fn serverinfo_offers_reports_to_paired_devices() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (host, _) = reporting_host(dir.path());
    let (_, owner) = client(dir.path(), true)?;
    host.state.identity.trust(&owner, true)?;
    host.set_extensions(CLIENT_REPORTS);
    let info = get(&host, "/serverinfo", Some(&owner));
    assert!(
        info.contains(&format!(
            "<RustyshineExtensions>{CLIENT_REPORTS}</RustyshineExtensions>"
        )),
        "{info}"
    );
    Ok(())
}
