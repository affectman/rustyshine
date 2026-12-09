use super::*;
use crate::{
    clipboard::{ClipboardProvider, ClipboardUpload, Kind, Offer, OfferSpec},
    extensions::{BINARY_CLIPBOARD, CLIPBOARD},
};
use rustls::{
    ClientConfig, ClientConnection, RootCertStore,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, pem::PemObject},
};
use std::{io::BufRead, sync::atomic::AtomicUsize};
use uuid::Uuid;

#[derive(Default)]
struct UploadState {
    written: AtomicUsize,
    committed: AtomicBool,
}

struct TestProvider {
    active: AtomicBool,
    upload: Arc<UploadState>,
}

impl ClipboardProvider for TestProvider {
    fn active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    fn open_upload(&self, _: &Offer) -> Result<Box<dyn ClipboardUpload>> {
        Ok(Box::new(TestUpload(self.upload.clone())))
    }

    fn open_download(&self, _: &Offer) -> Result<Box<dyn Read + Send>> {
        Ok(Box::new(io::Cursor::new(b"hello")))
    }
}

struct TestUpload(Arc<UploadState>);

impl Write for TestUpload {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.written.fetch_add(bytes.len(), Ordering::Release);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl ClipboardUpload for TestUpload {
    fn commit(self: Box<Self>, check_active: &dyn Fn() -> Result<()>) -> Result<()> {
        check_active()?;
        self.0.committed.store(true, Ordering::Release);
        Ok(())
    }
}

pub(super) fn client(
    host_dir: &std::path::Path,
    has_certificate: bool,
) -> Result<(Arc<ClientConfig>, String)> {
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from_pem_file(host_dir.join("host.pem"))?)?;
    let builder =
        ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots);
    if !has_certificate {
        return Ok((Arc::new(builder.with_no_client_auth()), String::new()));
    }
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_RSA_SHA256)?;
    let cert =
        rcgen::CertificateParams::new(vec!["clipboard.test".to_owned()])?.self_signed(&key)?;
    let fp = fingerprint(cert.der());
    let config = builder.with_client_auth_cert(
        vec![cert.der().clone()],
        PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
    )?;
    Ok((Arc::new(config), fp))
}

pub(super) type Client = io::BufReader<StreamOwned<ClientConnection, TcpStream>>;

pub(super) fn connect(host: &ProtocolServer, config: &Arc<ClientConfig>) -> Result<Client> {
    let socket = TcpStream::connect((Ipv4Addr::LOCALHOST, host.state.base - 5))?;
    socket.set_read_timeout(Some(Duration::from_secs(3)))?;
    socket.set_write_timeout(Some(Duration::from_secs(3)))?;
    let tls = ClientConnection::new(config.clone(), ServerName::try_from("rustyshine.local")?)?;
    Ok(io::BufReader::new(StreamOwned::new(tls, socket)))
}

pub(super) fn reply(reader: &mut Client) -> Result<(u16, Vec<u8>)> {
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let status: u16 = line
        .split_ascii_whitespace()
        .nth(1)
        .context("no HTTP response")?
        .parse()?;
    let mut length = 0;
    loop {
        line.clear();
        ensure!(reader.read_line(&mut line)? > 0, "incomplete HTTP headers");
        if line == "\r\n" {
            break;
        }
        if let Some(value) = line.strip_prefix("Content-Length: ") {
            length = value.trim().parse()?;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    Ok((status, body))
}

fn request(
    host: &ProtocolServer,
    config: &Arc<ClientConfig>,
    command: &str,
    suffix: &str,
) -> Result<(u16, Vec<u8>)> {
    let mut client = connect(host, config)?;
    write!(
        client.get_mut(),
        "{command} {}{suffix} HTTP/1.1\r\n\r\n",
        clipboard::PREFIX
    )?;
    reply(&mut client)
}

fn request_upload(host: &ProtocolServer, config: &Arc<ClientConfig>, size: u64) -> Result<Uuid> {
    let mut client = connect(host, config)?;
    let body = format!(r#"{{"kind":"file","name":"dir/example.bin","size":{size}}}"#);
    write!(
        client.get_mut(),
        "POST {}offers HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        clipboard::PREFIX,
        body.len()
    )?;
    let (status, body) = reply(&mut client)?;
    ensure!(status == 201, "upload offer was rejected with {status}");
    let body: serde_json::Value = serde_json::from_slice(&body)?;
    Ok(Uuid::parse_str(
        body["id"].as_str().context("missing offer ID")?,
    )?)
}

fn start_upload(
    host: &ProtocolServer,
    config: &Arc<ClientConfig>,
    id: Uuid,
    length: u64,
) -> Result<Client> {
    let mut client = connect(host, config)?;
    write!(
        client.get_mut(),
        "POST {}data/{id} HTTP/1.1\r\nContent-Length: {length}\r\nExpect: 100-continue\r\n\r\n",
        clipboard::PREFIX
    )?;
    Ok(client)
}

#[test]
fn binary_clipboard_refused_for_device_with_clipboard_off() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    let (credentials, owner) = client(dir.path(), true)?;
    let (_, other) = client(dir.path(), true)?;
    host.state.identity.trust(&owner, true)?;
    host.state.identity.trust(&other, true)?;
    let disabled = Arc::new(AtomicBool::new(false));
    host.set_extension_policy({
        let owner = owner.clone();
        let disabled = disabled.clone();
        move |fp| {
            if fp == owner && disabled.load(Ordering::Acquire) {
                0
            } else {
                BINARY_CLIPBOARD | CLIPBOARD
            }
        }
    });
    let launch = format!(
        "/launch?appid={}&rikey=11111111111111111111111111111111&rikeyid=1",
        app.id()
    );

    for clipboard_on in [true, false] {
        assert!(get(&host, &launch, Some(&owner)).contains("<gamesession>1"));
        let (_input, _) = play_with_extensions(
            &host,
            Ipv4Addr::LOCALHOST.into(),
            AudioLayout::Stereo,
            BINARY_CLIPBOARD | CLIPBOARD,
        );
        let generation = current_generation(&host);
        let clipboard = host.clipboard(generation);
        assert_eq!(clipboard.is_some(), clipboard_on);
        if let Some(clipboard) = &clipboard {
            clipboard.set_provider(Arc::new(TestProvider {
                active: AtomicBool::new(true),
                upload: Default::default(),
            }));
            disabled.store(true, Ordering::Release);
            host.refresh_clipboard_policy(generation + 1, 0);
            assert!(clipboard.allows_png());
        }
        let expected_status = if clipboard_on { 200 } else { 403 };
        assert_eq!(
            request(&host, &credentials, "GET", "offers")?.0,
            expected_status
        );
        if let Some(clipboard) = clipboard {
            host.refresh_clipboard_policy(generation, BINARY_CLIPBOARD);
            assert!(!clipboard.allows_png());
            assert_eq!(request(&host, &credentials, "GET", "offers")?.0, 200);
        }
        assert!(get(&host, "/cancel", Some(&owner)).contains("<cancel>1"));
    }
    let xml = get(&host, "/serverinfo", Some(&other));
    let mask = BINARY_CLIPBOARD | CLIPBOARD;
    assert!(xml.contains(&format!(
        "<RustyshineExtensions>{mask}</RustyshineExtensions>"
    )));
    Ok(())
}

#[test]
fn binary_clipboard_http_is_certificate_and_generation_bound() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    let (alice, owner) = client(dir.path(), true)?;
    let (bob, other) = client(dir.path(), true)?;
    let (anonymous, _) = client(dir.path(), false)?;
    host.state.identity.trust(&owner, true)?;
    host.state.identity.trust(&other, true)?;
    host.set_extensions(BINARY_CLIPBOARD | CLIPBOARD);
    let launch = format!(
        "/launch?appid={}&rikey=11111111111111111111111111111111&rikeyid=1",
        app.id()
    );
    assert!(get(&host, &launch, Some(&owner)).contains("<gamesession>1"));
    assert_eq!(request(&host, &alice, "GET", "offers")?.0, 403);
    let (_input, _) = play_with_extensions(
        &host,
        Ipv4Addr::LOCALHOST.into(),
        AudioLayout::Stereo,
        BINARY_CLIPBOARD | CLIPBOARD,
    );
    let generation = current_generation(&host);
    let session = host
        .clipboard(generation)
        .context("expected negotiated clipboard")?;
    let provider = Arc::new(TestProvider {
        active: AtomicBool::new(true),
        upload: Default::default(),
    });
    session.set_provider(provider.clone());
    for credentials in [&bob, &anonymous] {
        assert_eq!(request(&host, credentials, "GET", "offers")?.0, 403);
    }
    let mut cleartext = TcpStream::connect((Ipv4Addr::LOCALHOST, host.state.base))?;
    cleartext.set_read_timeout(Some(Duration::from_secs(3)))?;
    write!(
        cleartext,
        "GET {}offers HTTP/1.1\r\n\r\n",
        clipboard::PREFIX
    )?;
    let mut plaintext_reply = String::new();
    cleartext.read_to_string(&mut plaintext_reply)?;
    assert!(plaintext_reply.starts_with("HTTP/1.1 403 "));

    let id = request_upload(&host, &alice, 5)?;
    let offers: Vec<Offer> = serde_json::from_slice(&request(&host, &alice, "GET", "offers")?.1)?;
    assert_eq!(offers[0].name, "example.bin");
    assert_eq!(reply(&mut start_upload(&host, &alice, id, 5)?)?.0, 409);
    session.approve(id)?;
    assert_eq!(reply(&mut start_upload(&host, &alice, id, 4)?)?.0, 400);
    assert_eq!(reply(&mut start_upload(&host, &bob, id, 5)?)?.0, 403);
    let mut upload = start_upload(&host, &alice, id, 5)?;
    assert_eq!(reply(&mut upload)?.0, 100);
    upload.get_mut().write_all(b"hello")?;
    assert_eq!(reply(&mut upload)?.0, 204);
    assert!(provider.upload.committed.swap(false, Ordering::AcqRel));
    assert_eq!(reply(&mut start_upload(&host, &alice, id, 5)?)?.0, 404);

    let download = session.offer_download(OfferSpec {
        kind: Kind::File,
        name: "out.txt".into(),
        size: 5,
    })?;
    let (status, data) = request(&host, &alice, "GET", &format!("data/{download}"))?;
    assert_eq!((status, data.as_slice()), (200, b"hello".as_slice()));
    assert_eq!(
        request(&host, &alice, "GET", &format!("data/{download}"))?.0,
        404
    );

    let id = request_upload(&host, &alice, 64 * 1024 + 1)?;
    session.approve(id)?;
    let mut upload = start_upload(&host, &alice, id, 64 * 1024 + 1)?;
    assert_eq!(reply(&mut upload)?.0, 100);
    upload.get_mut().write_all(&[0; 64 * 1024])?;
    let deadline = Instant::now() + Duration::from_secs(1);
    while provider.upload.written.load(Ordering::Acquire) < 64 * 1024 + 5
        && Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        provider.upload.written.load(Ordering::Acquire),
        64 * 1024 + 5
    );
    assert_eq!(
        request(&host, &alice, "DELETE", &format!("offers/{id}"))?.0,
        204
    );
    upload.get_mut().write_all(b"x")?;
    assert!(reply(&mut upload).is_err());
    assert!(!provider.upload.committed.load(Ordering::Acquire));
    assert_eq!(
        provider.upload.written.load(Ordering::Acquire),
        64 * 1024 + 5
    );

    host.set_extensions(BINARY_CLIPBOARD);
    assert!(!session.allows_png());
    let empty = request_upload(&host, &alice, 0)?;
    session.approve(empty)?;
    let mut upload = start_upload(&host, &alice, empty, 0)?;
    assert_eq!(reply(&mut upload)?.0, 100);
    assert_eq!(reply(&mut upload)?.0, 204);
    assert!(provider.upload.committed.swap(false, Ordering::AcqRel));

    let expired = request_upload(&host, &alice, 5)?;
    interrupt(&host);
    assert!(
        matches!(host.events.recv_timeout(Duration::from_secs(3))?, SessionEvent::Interrupted { generation: id } if id == generation)
    );
    assert_eq!(request(&host, &alice, "GET", "offers")?.0, 403);
    assert!(
        get(
            &host,
            "/resume?rikey=22222222222222222222222222222222&rikeyid=2",
            Some(&owner)
        )
        .contains("<resume>1")
    );
    let (_input, _) = play_with_extensions(
        &host,
        Ipv4Addr::LOCALHOST.into(),
        AudioLayout::Stereo,
        BINARY_CLIPBOARD,
    );
    let renewed = current_generation(&host);
    assert_ne!(generation, renewed);
    host.clipboard(renewed)
        .context("expected new clipboard lease")?
        .set_provider(provider);
    assert_eq!(reply(&mut start_upload(&host, &alice, expired, 5)?)?.0, 404);
    assert!(host.revoke(&owner)?);
    assert_eq!(request(&host, &alice, "GET", "offers")?.0, 403);
    assert!(host.clipboard(generation).is_none());
    assert!(host.clipboard(renewed).is_none());
    assert!(!session.reject(expired));
    Ok(())
}
