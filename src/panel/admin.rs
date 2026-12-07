use super::PanelListener;
use anyhow::{Context, Result, ensure};
use ring::{
    digest, pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    net::{IpAddr, Ipv4Addr},
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        crypto::ring::default_provider,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    },
};

#[derive(Serialize, Deserialize)]
struct Credentials {
    address: Ipv4Addr,
    salt: String,
    hash: String,
    certificate: String,
    key: String,
    fingerprint: String,
}
pub struct Admin {
    path: PathBuf,
    port: u16,
    vpn: Option<Ipv4Addr>,
    config: Option<Credentials>,
    server: Option<PanelListener>,
    error: Option<String>,
    sessions: HashMap<String, Instant>,
    pub(super) csrf: String,
    attempts: HashMap<IpAddr, SignIn>,
    pbkdf2_at: Vec<Instant>,
}
struct SignIn {
    failures: u32,
    last: Instant,
}
// An address is forgotten an hour after its wait ends, so failures stop adding up
// over days and the map stays bounded by the addresses active in the last hour.
const FORGET_AFTER: Duration = Duration::from_secs(3600);
impl SignIn {
    fn forgotten(&self) -> bool {
        self.last.elapsed() >= sign_in_backoff(self.failures) + FORGET_AFTER
    }
}
fn sign_in_backoff(failures: u32) -> Duration {
    if failures < 3 {
        Duration::ZERO
    } else {
        Duration::from_secs(1 << (failures - 3).min(10))
    }
}
fn management_address(address: Ipv4Addr, vpn: Option<Ipv4Addr>) -> bool {
    !address.is_loopback()
        && rustyshine_protocol::net::private_ipv4_peer(address, Some(address.into()), vpn)
}
impl Credentials {
    fn tls(&self) -> Result<TlsAcceptor> {
        let tls = ServerConfig::builder_with_provider(Arc::new(default_provider()))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(
                CertificateDer::pem_slice_iter(self.certificate.as_bytes())
                    .collect::<Result<Vec<_>, _>>()?,
                PrivateKeyDer::from_pem_slice(self.key.as_bytes())?,
            )?;
        Ok(TlsAcceptor::from(Arc::new(tls)))
    }
}
fn iterations() -> NonZeroU32 {
    NonZeroU32::new(600_000).unwrap()
}
/// One password check costs a few hundred milliseconds on the thread that also serves
/// the owner's local panel. Addresses that rotate could otherwise keep that thread
/// hashing and leave the owner with 503s, so the whole host checks one password a second.
const HASHES_PER_SECOND: usize = 1;
fn spend_hash_budget(recent: &mut Vec<Instant>) -> bool {
    recent.retain(|t| t.elapsed() < Duration::from_secs(1));
    if recent.len() >= HASHES_PER_SECOND {
        return false;
    }
    recent.push(Instant::now());
    true
}
impl Admin {
    pub fn open(dir: &Path, port: u16, vpn: Option<Ipv4Addr>) -> Self {
        let path = dir.join("panel-access.json");
        let mut admin = Self {
            path,
            port,
            vpn,
            config: None,
            server: None,
            error: None,
            sessions: HashMap::new(),
            csrf: uuid::Uuid::new_v4().to_string(),
            attempts: HashMap::new(),
            pbkdf2_at: Vec::new(),
        };
        let result = (|| -> Result<()> {
            let bytes = match fs::read(&admin.path) {
                Ok(b) => b,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(e.into()),
            };
            admin.config = serde_json::from_slice(&bytes)?;
            if let Some(c) = &admin.config {
                admin.server = Some(admin.listen(c)?);
            }
            Ok(())
        })();
        if let Err(e) = result {
            admin.error = Some(format!("HTTPS: {e:#}"));
        }
        admin
    }
    fn listen(&self, c: &Credentials) -> Result<PanelListener> {
        ensure!(
            management_address(c.address, self.vpn),
            "Выберите частный адрес LAN или VPN"
        );
        PanelListener::bind_remote(c.address, self.port, c.tls()?, self.vpn)
    }
    pub fn requests(&self) -> Option<&crossbeam_channel::Receiver<super::listener::Message>> {
        Some(&self.server.as_ref()?.requests)
    }
    pub fn authority(&self) -> Option<std::net::SocketAddr> {
        self.server.as_ref().map(|listener| listener.address)
    }
    pub fn refresh_listener(&mut self) {
        let Some(config) = &self.config else { return };
        let present = crate::host::network::interfaces()
            .iter()
            .any(|i| i.address == config.address);
        self.refresh_on_interface(present, Self::listen);
    }
    fn refresh_on_interface(
        &mut self,
        present: bool,
        bind: impl FnOnce(&Self, &Credentials) -> Result<PanelListener>,
    ) {
        let Some(config) = &self.config else { return };
        if !present {
            self.server = None;
            self.sessions.clear();
            self.error = Some(format!("HTTPS: адрес {} недоступен", config.address));
        } else if self.server.is_none() {
            match bind(self, config) {
                Ok(listener) => {
                    self.server = Some(listener);
                    self.error = None;
                }
                Err(e) => self.error = Some(format!("HTTPS: {e:#}")),
            }
        }
    }
    pub fn view(&self, remote: bool) -> Value {
        json!({"remote":remote,"address":self.config.as_ref().map(|c|format!("{}:{}", c.address,self.port)),"fingerprint":self.config.as_ref().map(|c|&c.fingerprint),"error":self.error})
    }
    pub fn configure(&mut self, value: Value) -> Result<()> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Change {
            address: Option<Ipv4Addr>,
            password: Option<String>,
        }
        ensure!(
            value.get("address").is_some(),
            "Не указан адрес удалённого управления"
        );
        let change: Change = serde_json::from_value(value)?;
        let Some(address) = change.address else {
            crate::settings::save_json(&self.path, &None::<Credentials>)?;
            self.server = None;
            self.config = None;
            self.sessions.clear();
            self.error = None;
            return Ok(());
        };
        ensure!(
            management_address(address, self.vpn)
                && crate::host::network::interfaces()
                    .iter()
                    .any(|i| i.address == address),
            "Выберите частный адрес LAN или VPN"
        );
        let password = change.password.context("Введите пароль владельца")?;
        ensure!(
            (12..=128).contains(&password.chars().count()),
            "Пароль владельца должен содержать от 12 до 128 символов"
        );
        let mut salt = [0; 16];
        SystemRandom::new()
            .fill(&mut salt)
            .map_err(|_| anyhow::anyhow!("Random source unavailable"))?;
        let mut hash = [0; 32];
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            iterations(),
            &salt,
            password.as_bytes(),
            &mut hash,
        );
        let (certificate, key, fingerprint) =
            if let Some(old) = self.config.as_ref().filter(|c| c.address == address) {
                (
                    old.certificate.clone(),
                    old.key.clone(),
                    old.fingerprint.clone(),
                )
            } else {
                let cert = rcgen::generate_simple_self_signed(vec![address.to_string()])?;
                let fingerprint =
                    hex::encode(digest::digest(&digest::SHA256, cert.cert.der()).as_ref());
                (
                    cert.cert.pem(),
                    cert.signing_key.serialize_pem(),
                    fingerprint,
                )
            };
        let cfg = Credentials {
            address,
            salt: hex::encode(salt),
            hash: hex::encode(hash),
            certificate,
            key,
            fingerprint,
        };
        let new_server = if self.server.is_none()
            || !self.config.as_ref().is_some_and(|c| c.address == address)
        {
            Some(self.listen(&cfg)?)
        } else {
            None
        };
        crate::settings::save_json(&self.path, &Some(&cfg))?;
        if let Some(server) = new_server {
            self.server = Some(server);
        }
        self.config = Some(cfg);
        self.sessions.clear();
        self.attempts.clear();
        self.pbkdf2_at.clear();
        self.error = None;
        Ok(())
    }
    pub fn login(&mut self, peer: IpAddr, password: &str) -> Result<String> {
        self.attempts.retain(|_, bucket| !bucket.forgotten());
        if let Some(bucket) = self.attempts.get(&peer) {
            ensure!(
                bucket.last.elapsed() >= sign_in_backoff(bucket.failures),
                "Too many sign-in attempts from this address"
            );
        }
        ensure!(
            spend_hash_budget(&mut self.pbkdf2_at),
            "Too many sign-in attempts. Try again in a moment"
        );
        let cfg = self
            .config
            .as_ref()
            .context("Удалённое управление отключено")?;
        let salt = hex::decode(&cfg.salt)?;
        let hash = hex::decode(&cfg.hash)?;
        if pbkdf2::verify(
            pbkdf2::PBKDF2_HMAC_SHA256,
            iterations(),
            &salt,
            password.as_bytes(),
            &hash,
        )
        .is_err()
        {
            let bucket = self.attempts.entry(peer).or_insert(SignIn {
                failures: 0,
                last: Instant::now(),
            });
            bucket.failures = bucket.failures.saturating_add(1);
            bucket.last = Instant::now();
            anyhow::bail!("Неверный пароль владельца");
        }
        self.sessions
            .retain(|_, t| t.elapsed() < Duration::from_secs(8 * 3600));
        if self.sessions.len() >= 32
            && let Some(key) = self
                .sessions
                .iter()
                .min_by_key(|(_, t)| **t)
                .map(|(k, _)| k.clone())
        {
            self.sessions.remove(&key);
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        self.sessions.insert(id.clone(), Instant::now());
        self.attempts.remove(&peer);
        Ok(id)
    }
    pub fn authenticated(&self, cookie: &str) -> bool {
        self.sessions
            .get(cookie)
            .is_some_and(|t| t.elapsed() < Duration::from_secs(8 * 3600))
    }
    pub fn logout(&mut self, cookie: &str) {
        self.sessions.remove(cookie);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_in_backoff_grows_after_three_failures() {
        assert_eq!(sign_in_backoff(0), Duration::ZERO);
        assert_eq!(sign_in_backoff(2), Duration::ZERO);
        assert_eq!(sign_in_backoff(3), Duration::from_secs(1));
        assert_eq!(sign_in_backoff(5), Duration::from_secs(4));
        assert_eq!(sign_in_backoff(40), Duration::from_secs(1024));
        let recent = SignIn {
            failures: 12,
            last: Instant::now(),
        };
        assert!(!recent.forgotten());
        let quiet = SignIn {
            failures: 12,
            last: Instant::now() - sign_in_backoff(12) - FORGET_AFTER,
        };
        assert!(quiet.forgotten());
    }

    #[test]
    fn password_checks_leave_the_panel_thread_most_of_each_second() {
        let mut recent = Vec::new();
        assert!(spend_hash_budget(&mut recent));
        assert!(!spend_hash_budget(&mut recent));
        recent[0] -= Duration::from_secs(1);
        assert!(spend_hash_budget(&mut recent));
    }

    use crate::panel::PanelHttp;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::{SocketAddr, TcpListener, TcpStream},
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };
    use tokio_rustls::rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

    struct Browser {
        config: Arc<ClientConfig>,
        address: SocketAddr,
    }
    impl Browser {
        fn request(
            &self,
            path: &str,
            headers: &str,
            body: Option<&str>,
        ) -> Result<(u16, String, String)> {
            let tls = ClientConnection::new(self.config.clone(), self.address.ip().into())?;
            let socket = TcpStream::connect_timeout(&self.address, Duration::from_secs(5))?;
            socket.set_read_timeout(Some(Duration::from_secs(60)))?;
            socket.set_write_timeout(Some(Duration::from_secs(5)))?;
            let mut stream = StreamOwned::new(tls, socket);
            let method = if body.is_some() { "POST" } else { "GET" };
            let body = body.unwrap_or("");
            write!(
                stream,
                "{method} {path} HTTP/1.1\r\nHost: {}\r\nOrigin: https://{}\r\n{headers}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                self.address,
                self.address,
                body.len()
            )?;
            stream.flush()?;
            let mut reader = BufReader::new(stream);
            let mut lines = (&mut reader).lines();
            let status = lines.next().context("Missing HTTP response")??;
            let code = status
                .split_whitespace()
                .nth(1)
                .context("Missing status")?
                .parse()?;
            let mut cookie = String::new();
            let mut length = 0;
            for line in lines {
                let line = line?;
                if line.is_empty() {
                    break;
                }
                let (name, value) = line.split_once(':').context("Malformed HTTP header")?;
                if name.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse()?;
                }
                if name.eq_ignore_ascii_case("set-cookie") {
                    cookie = value.trim().to_owned();
                }
            }
            let mut bytes = vec![0; length];
            reader.read_exact(&mut bytes)?;
            Ok((code, cookie, String::from_utf8(bytes)?))
        }
    }

    #[test]
    fn stored_certificate_login_pin_logout_and_listener_shutdown() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = socket.local_addr()?;
        let cert = rcgen::generate_simple_self_signed(vec![address.ip().to_string()])?;
        let mut roots = RootCertStore::empty();
        roots.add(cert.cert.der().clone())?;
        let fingerprint = hex::encode(digest::digest(&digest::SHA256, cert.cert.der()));
        let password = "private test account";
        let salt = [41; 16];
        let mut hash = [0; 32];
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            iterations(),
            &salt,
            password.as_bytes(),
            &mut hash,
        );
        let saved = Credentials {
            address: Ipv4Addr::LOCALHOST,
            salt: hex::encode(salt),
            hash: hex::encode(hash),
            certificate: cert.cert.pem(),
            key: cert.signing_key.serialize_pem(),
            fingerprint: fingerprint.clone(),
        };
        crate::settings::save_json(&dir.path().join("panel-access.json"), &saved)?;
        let mut admin = Admin::open(dir.path(), address.port(), None);
        // Production binds to a private interface. Use the same stored credentials on a reserved loopback socket.
        assert!(admin.server.is_none());
        assert!(admin.authority().is_none());
        let bind_fixture =
            |a: &Admin, c: &Credentials| PanelListener::bind(c.address, a.port, Some(c.tls()?));
        admin.refresh_on_interface(true, bind_fixture);
        assert!(admin.authority().is_none(), "port is occupied");
        drop(socket);
        admin.refresh_on_interface(true, bind_fixture);
        assert_eq!(admin.authority(), Some(address));
        admin.refresh_on_interface(false, bind_fixture);
        assert!(admin.authority().is_none());
        admin.refresh_on_interface(true, bind_fixture);
        assert_eq!(admin.authority(), Some(address));
        admin.configure(json!({"address": null}))?;
        assert!(admin.authority().is_none());
        assert!(
            Admin::open(dir.path(), address.port(), None)
                .config
                .is_none()
        );
        crate::settings::save_json(&dir.path().join("panel-access.json"), &saved)?;
        admin = Admin::open(dir.path(), address.port(), None);
        admin.refresh_on_interface(true, bind_fixture);
        let local = PanelListener::bind(Ipv4Addr::LOCALHOST, 0, None)?;
        let http = PanelHttp::for_test(dir.path(), address.port());
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let worker = std::thread::spawn(move || {
            let games = std::cell::RefCell::new(Vec::<Value>::new());
            http.serve(
                local,
                worker_stop,
                |path, body| match path {
                    "/state" => Ok(json!({"settings": {"games": *games.borrow()}})),
                    "/games/save" => {
                        games
                            .borrow_mut()
                            .push(body.context("game body")?["game"].clone());
                        Ok(json!({}))
                    }
                    "/pin" => {
                        ensure!(body.context("PIN body")?["pin"] == "1234");
                        Ok(json!({"accepted":true}))
                    }
                    _ => anyhow::bail!("Unexpected route"),
                },
                admin,
                |_| (),
            )
        });
        let browser = Browser {
            address,
            config: Arc::new(
                ClientConfig::builder_with_provider(Arc::new(default_provider()))
                    .with_safe_default_protocol_versions()?
                    .with_root_certificates(roots)
                    .with_no_client_auth(),
            ),
        };
        let check = (|| -> Result<()> {
            ensure!(browser.request("/state", "", None)?.0 == 401);
            ensure!(
                browser
                    .request("/admin/login", "", Some(r#"{"password":"incorrect"}"#))?
                    .0
                    == 400
            );
            // The host checks one password a second.
            std::thread::sleep(Duration::from_secs(1));
            let (status, cookie, _) = browser.request(
                "/admin/login",
                "",
                Some(r#"{"password":"private test account"}"#),
            )?;
            ensure!(status == 200 && cookie.starts_with("__Host-rustyshine="));
            for attribute in ["Secure", "HttpOnly", "Path=/", "SameSite=Strict"] {
                ensure!(cookie.split("; ").any(|part| part == attribute));
            }
            let cookie = format!("Cookie: {}\r\n", cookie.split(';').next().unwrap());
            let (status, _, state) = browser.request("/state", &cookie, None)?;
            let state: Value = serde_json::from_str(&state)?;
            ensure!(status == 200 && state["admin"]["fingerprint"] == fingerprint);
            ensure!(
                state["token"] != "csrf",
                "the remote session received local CSRF"
            );
            let headers = format!(
                "{cookie}X-Rustyshine-Token: {}\r\n",
                state["token"].as_str().context("CSRF token")?
            );
            let (status, _, result) =
                browser.request("/pin", &headers, Some(r#"{"pin":"1234"}"#))?;
            ensure!(status == 200 && serde_json::from_str::<Value>(&result)?["accepted"] == true);
            #[cfg(windows)]
            {
                let draft = json!({"game":{"name":"Example","executable":"Example.exe","args":[],"working_directory":null}}).to_string();
                ensure!(browser.request("/games/save", &headers, Some(&draft))?.0 == 200);
                ensure!(browser.request("/games/approve", &headers, Some(&draft))?.0 == 403);
                let (_, _, state) = browser.request("/state", &cookie, None)?;
                let state: Value = serde_json::from_str(&state)?;
                ensure!(state["game_approvals"] == json!([false]));
            }
            let (status, expired, _) = browser.request("/admin/logout", &headers, Some("{}"))?;
            ensure!(status == 200 && expired.contains("Max-Age=0"));
            ensure!(browser.request("/state", &cookie, None)?.0 == 401);
            Ok(())
        })();
        let idle = TcpStream::connect(address)?;
        let start = Instant::now();
        stop.store(true, Ordering::Release);
        worker.join().unwrap();
        check?;
        assert!(start.elapsed() < Duration::from_secs(3));
        drop(idle);
        TcpListener::bind(address)?;
        Ok(())
    }
}
