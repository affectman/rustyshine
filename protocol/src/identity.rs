use anyhow::{Context, Result, anyhow, bail, ensure};
use aws_lc_rs::{
    cipher::{AES_128, DecryptingKey, DecryptionContext, EncryptingKey, UnboundCipherKey},
    digest::{self, Digest},
    rand::{SecureRandom, SystemRandom},
};
use rustls::{
    DigitallySignedStruct, ServerConfig, SignatureScheme,
    client::danger::HandshakeSignatureValid,
    pki_types::{CertificateDer, PrivateKeyDer, UnixTime, pem::PemObject},
    server::danger::{ClientCertVerified, ClientCertVerifier},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::Write,
    net::{IpAddr, Ipv6Addr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use x509_parser::prelude::*;

pub fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut tmp =
        tempfile::NamedTempFile::new_in(path.parent().context("missing state directory")?)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}
fn certificate(bytes: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    let (_, cert) = X509Certificate::from_der(bytes).map_err(|_| anyhow!("Invalid certificate"))?;
    Ok((
        cert.signature_value.data.to_vec(),
        cert.public_key().subject_public_key.data.to_vec(),
    ))
}
fn der(pem: &[u8]) -> Result<Vec<u8>> {
    Ok(CertificateDer::from_pem_slice(pem)?.to_vec())
}
pub fn fingerprint(bytes: &[u8]) -> String {
    hex::encode(digest::digest(&digest::SHA256, bytes))
}
/// SHA-256 over `parts` in order.
fn sha256(parts: &[&[u8]]) -> Digest {
    let mut context = digest::Context::new(&digest::SHA256);
    for part in parts {
        context.update(part);
    }
    context.finish()
}
#[derive(Debug)]
struct ClientProof;
impl ClientCertVerifier for ClientProof {
    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        &[]
    }
    fn client_auth_mandatory(&self) -> bool {
        false
    }
    fn verify_client_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        certificate(cert).map_err(|_| {
            rustls::Error::InvalidCertificate(rustls::CertificateError::BadEncoding)
        })?;
        // Moonlight presents a self-signed identity. HTTP authorizes the DER fingerprint after proof of possession.
        Ok(ClientCertVerified::assertion())
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![
            SignatureScheme::RSA_PSS_SHA256,
            SignatureScheme::RSA_PKCS1_SHA256,
        ]
    }
    fn verify_tls12_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        use aws_lc_rs::signature::*;
        let alg = match sig.scheme {
            SignatureScheme::RSA_PSS_SHA256 => &RSA_PSS_2048_8192_SHA256,
            SignatureScheme::RSA_PKCS1_SHA256 => &RSA_PKCS1_2048_8192_SHA256,
            _ => {
                return Err(rustls::Error::InvalidCertificate(
                    rustls::CertificateError::BadSignature,
                ));
            }
        };
        let (_, key) = certificate(cert).map_err(|_| {
            rustls::Error::InvalidCertificate(rustls::CertificateError::BadEncoding)
        })?;
        UnparsedPublicKey::new(alg, key)
            .verify(msg, sig.signature())
            .map_err(|_| {
                rustls::Error::InvalidCertificate(rustls::CertificateError::BadSignature)
            })?;
        Ok(HandshakeSignatureValid::assertion())
    }
    fn verify_tls13_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        if sig.scheme != SignatureScheme::RSA_PSS_SHA256 {
            return Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::BadSignature,
            ));
        }
        self.verify_tls12_signature(msg, cert, sig)
    }
}
#[derive(Serialize, Deserialize, Clone)]
struct Trust {
    unique_id: String,
    paired_certs: BTreeSet<String>,
    /// What a device called itself when it paired, by its certificate fingerprint.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    names: BTreeMap<String, String>,
}
pub struct Identity {
    _profile_lock: std::fs::File,
    pem: String,
    signature: Vec<u8>,
    signer: aws_lc_rs::signature::RsaKeyPair,
    pub tls: Arc<ServerConfig>,
    state: Mutex<Trust>,
    path: PathBuf,
    pending: Mutex<Option<Pair>>,
    attempts: Mutex<HashMap<IpAddr, (u32, Instant)>>,
}

const PAIR_LIMIT: u32 = 8;
const PAIR_WINDOW: Duration = Duration::from_secs(600);
const PAIR_TTL: Duration = Duration::from_secs(120);
/// Beyond this many sources in the window new ones are refused, so the map stays small.
const PAIR_SOURCES: usize = 256;

/// Where a pairing attempt comes from. A device picks any address in its IPv6 /64, so the
/// network counts as one source, not each address.
fn pair_source(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & !u128::from(u64::MAX))),
        v4 => v4,
    }
}

fn allow_attempt(attempts: &mut HashMap<IpAddr, (u32, Instant)>, ip: IpAddr) -> bool {
    // Keep only sources seen in the current window, and no more than `PAIR_SOURCES`.
    attempts.retain(|_, (_, since)| since.elapsed() < PAIR_WINDOW);
    let source = pair_source(ip);
    if !attempts.contains_key(&source) && attempts.len() >= PAIR_SOURCES {
        return false;
    }
    let entry = attempts.entry(source).or_insert((0, Instant::now()));
    if entry.1.elapsed() >= PAIR_WINDOW {
        *entry = (0, Instant::now());
    }
    if entry.0 >= PAIR_LIMIT {
        return false;
    }
    entry.0 += 1;
    true
}

fn request_label(name: Option<&str>, ip: IpAddr, cert: &[u8]) -> String {
    let fp = fingerprint(cert);
    let from = format!("{ip} · {}", &fp[..fp.len().min(16)]);
    name.map_or_else(|| from.clone(), |name| format!("{name} · {from}"))
}

/// What a device calls itself, cut to what fits a list. Every Moonlight sends `roth`, the
/// code name of the first SHIELD, which tells its owner nothing.
fn device_name(params: &Params) -> Option<String> {
    let name: String = params
        .get("devicename")?
        .chars()
        .filter(|c| c.is_alphanumeric() || " ·-_.()".contains(*c))
        .take(40)
        .collect();
    Some(name.trim().to_owned()).filter(|name| !name.is_empty() && name != "roth")
}
struct Pair {
    id: String,
    name: Option<String>,
    ip: std::net::IpAddr,
    since: Instant,
    cert: Vec<u8>,
    salt: [u8; 16],
    key: Option<[u8; 16]>,
    pin: Option<crossbeam_channel::Sender<()>>,
    secret: [u8; 16],
    challenge: [u8; 16],
    expected: Option<Vec<u8>>,
    phase: u8,
}
type Params = std::collections::HashMap<String, String>;

pub(crate) fn pairing_material(params: &Params) -> Result<(Vec<u8>, [u8; 16])> {
    let cert = der(&hex::decode(
        params.get("clientcert").context("clientcert")?,
    )?)?;
    certificate(&cert)?;
    let salt = pairing_salt(params.get("salt").context("salt")?)?;
    Ok((cert, salt))
}

pub(crate) fn pairing_salt(raw: &str) -> Result<[u8; 16]> {
    hex::decode(raw)?
        .try_into()
        .map_err(|_| anyhow!("salt size"))
}
/// AES-128 over whole blocks, each on its own (ECB), as GameStream pairing does.
fn block(key: &[u8; 16], buf: &mut [u8], decrypt: bool) -> Result<()> {
    ensure!(buf.len().is_multiple_of(16), "invalid AES block");
    let key = UnboundCipherKey::new(&AES_128, key)?;
    if decrypt {
        DecryptingKey::ecb(key)?.decrypt(buf, DecryptionContext::None)?;
    } else {
        EncryptingKey::ecb(key)?.encrypt(buf)?;
    }
    Ok(())
}
impl Identity {
    pub fn open(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let profile_lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("host.lock"))?;
        profile_lock
            .try_lock()
            .context("Another host is using the same Rustyshine profile")?;
        let cert = dir.join("host.pem");
        let key = dir.join("host-key.pem");
        if !cert.exists() {
            let secret = match std::fs::read_to_string(&key) {
                Ok(existing) => existing,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let fresh =
                        rcgen::KeyPair::generate_for(&rcgen::PKCS_RSA_SHA256)?.serialize_pem();
                    atomic(&key, fresh.as_bytes())?;
                    fresh
                }
                Err(e) => return Err(e.into()),
            };
            let pair = rcgen::KeyPair::from_pem_and_sign_algo(&secret, &rcgen::PKCS_RSA_SHA256)?;
            let mut params = rcgen::CertificateParams::new(vec!["rustyshine.local".into()])?;
            params
                .distinguished_name
                .push(rcgen::DnType::CommonName, "Rustyshine");
            let pem = params.self_signed(&pair)?.pem();
            atomic(&cert, pem.as_bytes())?;
        }
        let pem = std::fs::read_to_string(cert)?;
        let key = std::fs::read_to_string(key)?;
        let pem_der = der(pem.as_bytes())?;
        let signature = certificate(&pem_der)?.0;
        let private = PrivateKeyDer::from_pem_slice(key.as_bytes()).context("host key")?;
        let signer = aws_lc_rs::signature::RsaKeyPair::from_pkcs8(private.secret_der())
            .map_err(|_| anyhow!("Invalid RSA private key"))?;
        // The TLS of GameStream runs on aws-lc-rs, the provider rustls keeps developing. The
        // stream ciphers and the pairing signatures still use ring directly.
        let tls = ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_client_cert_verifier(Arc::new(ClientProof))
        .with_single_cert(vec![pem_der.into()], private)?;
        let path = dir.join("trust.toml");
        let state = match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let state = Trust {
                    unique_id: uuid::Uuid::new_v4().to_string(),
                    paired_certs: BTreeSet::new(),
                    names: BTreeMap::new(),
                };
                atomic(&path, toml::to_string(&state)?.as_bytes())?;
                state
            }
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            _profile_lock: profile_lock,
            pem,
            signature,
            signer,
            tls: Arc::new(tls),
            state: Mutex::new(state),
            path,
            pending: Mutex::new(None),
            attempts: Mutex::default(),
        })
    }
    pub fn cancel_pending(&self) {
        self.pending.lock().unwrap().take();
    }
    pub fn pending_request(&self) -> Option<(String, String)> {
        let slot = self.pending.lock().unwrap();
        let pair = slot
            .as_ref()
            .filter(|p| p.pin.is_some() && p.since.elapsed() < PAIR_TTL)?;
        let label = request_label(pair.name.as_deref(), pair.ip, &pair.cert);
        Some((pair.id.clone(), label))
    }
    pub fn reject_pending(&self, id: &str) -> Result<()> {
        let mut slot = self.pending.lock().unwrap();
        let Some(pair) = slot
            .take_if(|pair| pair.id == id && pair.pin.is_some() && pair.since.elapsed() < PAIR_TTL)
        else {
            bail!("Expired pairing");
        };
        // A rejected address waits out the attempt window. Otherwise a LAN host that asks
        // again every couple of minutes would keep the single pairing slot for itself.
        self.attempts
            .lock()
            .unwrap()
            .insert(pair_source(pair.ip), (PAIR_LIMIT, Instant::now()));
        Ok(())
    }
    pub fn uuid(&self) -> String {
        self.state.lock().unwrap().unique_id.clone()
    }
    pub fn trusted(&self, fp: &str) -> bool {
        self.state.lock().unwrap().paired_certs.contains(fp)
    }
    pub fn clients(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .paired_certs
            .iter()
            .cloned()
            .collect()
    }
    /// The names paired devices gave themselves, by fingerprint.
    pub fn client_names(&self) -> BTreeMap<String, String> {
        self.state.lock().unwrap().names.clone()
    }
    pub fn trust(&self, fp: &str, add: bool) -> Result<bool> {
        self.edit_trust(|trust| {
            if add {
                trust.paired_certs.insert(fp.into())
            } else {
                trust.names.remove(fp);
                trust.paired_certs.remove(fp)
            }
        })
    }
    /// Change the trust file with `edit`, which tells whether there is something to save.
    fn edit_trust(&self, edit: impl FnOnce(&mut Trust) -> bool) -> Result<bool> {
        let mut state = self.state.lock().unwrap();
        let mut next = state.clone();
        let changed = edit(&mut next);
        if changed {
            atomic(&self.path, toml::to_string(&next)?.as_bytes())?;
            *state = next;
        }
        Ok(changed)
    }
    pub fn pin(&self, id: &str, pin: &str) -> Result<()> {
        ensure!(
            pin.len() == 4 && pin.bytes().all(|x| x.is_ascii_digit()),
            "PIN must have four digits"
        );
        let mut slot = self.pending.lock().unwrap();
        let pair = slot.as_mut().context("No pending pairing")?;
        ensure!(
            pair.id == id && pair.since.elapsed() < PAIR_TTL,
            "Expired pairing"
        );
        let hash = sha256(&[&pair.salt, pin.as_bytes()]);
        let waiter = pair.pin.take().context("PIN already submitted")?;
        pair.key = Some(hash.as_ref()[..16].try_into()?);
        waiter.send(())?;
        Ok(())
    }
    pub fn pair(
        &self,
        ip: std::net::IpAddr,
        params: &Params,
        notify: &dyn Fn(String),
    ) -> Result<String> {
        params.get("uniqueid").context("uniqueid")?;
        let phrase = params.get("phrase").map(String::as_str);
        if phrase == Some("getservercert") {
            let (cert, salt) = pairing_material(params)?;
            {
                let mut attempts = self.attempts.lock().unwrap();
                ensure!(allow_attempt(&mut attempts, ip), "pairing busy");
            }
            let attempt_id = uuid::Uuid::new_v4().to_string();
            let (tx, rx) = crossbeam_channel::bounded(1);
            {
                let mut slot = self.pending.lock().unwrap();
                let held_by_other = slot
                    .as_ref()
                    .is_some_and(|p| p.ip != ip && p.since.elapsed() < PAIR_TTL);
                ensure!(!held_by_other, "pairing busy");
                *slot = Some(Pair {
                    id: attempt_id.clone(),
                    name: device_name(params),
                    ip,
                    since: Instant::now(),
                    cert,
                    salt,
                    key: None,
                    pin: Some(tx),
                    secret: [0; 16],
                    challenge: [0; 16],
                    expected: None,
                    phase: 0,
                });
            }
            notify(attempt_id);
            rx.recv_timeout(PAIR_TTL)?;
            return Ok(format!("<plaincert>{}</plaincert>", hex::encode(&self.pem)));
        }
        let mut slot = self.pending.lock().unwrap();
        let p = slot.as_mut().context("No pairing in progress")?;
        ensure!(
            p.ip == ip && p.since.elapsed() < PAIR_TTL,
            "Expired pairing"
        );
        if let Some(raw) = params.get("salt") {
            let salt = pairing_salt(raw)?;
            ensure!(salt == p.salt, "Expired pairing");
        }
        let key = p.key.context("PIN missing")?;
        if let Some(q) = params.get("clientchallenge") {
            ensure!(p.phase == 0, "pairing step");
            let mut challenge = hex::decode(q)?;
            ensure!(challenge.len() == 16, "challenge size");
            block(&key, &mut challenge, true)?;
            let rng = SystemRandom::new();
            rng.fill(&mut p.secret)
                .and_then(|_| rng.fill(&mut p.challenge))
                .map_err(|_| anyhow!("System random source unavailable"))?;
            let mut reply = sha256(&[&challenge, &self.signature, &p.secret])
                .as_ref()
                .to_vec();
            reply.extend(p.challenge);
            block(&key, &mut reply, false)?;
            p.phase = 1;
            return Ok(format!(
                "<challengeresponse>{}</challengeresponse>",
                hex::encode(reply)
            ));
        }
        if let Some(q) = params.get("serverchallengeresp") {
            ensure!(p.phase == 1, "pairing step");
            let mut digest = hex::decode(q)?;
            ensure!(digest.len() == 32, "hash size");
            block(&key, &mut digest, true)?;
            p.expected = Some(digest);
            p.phase = 2;
            let mut proof = vec![0; 16 + self.signer.public_modulus_len()];
            proof[..16].copy_from_slice(&p.secret);
            self.signer
                .sign(
                    &aws_lc_rs::signature::RSA_PKCS1_SHA256,
                    &aws_lc_rs::rand::SystemRandom::new(),
                    &p.secret,
                    &mut proof[16..],
                )
                .map_err(|_| anyhow!("RSA signing failed"))?;
            return Ok(format!(
                "<pairingsecret>{}</pairingsecret>",
                hex::encode(proof)
            ));
        }
        if let Some(q) = params.get("clientpairingsecret") {
            ensure!(p.phase == 2, "pairing step");
            let p = slot.take().unwrap();
            let proof = hex::decode(q)?;
            ensure!(proof.len() > 16, "invalid proof");
            let (signature, key) = certificate(&p.cert)?;
            let hash = sha256(&[&p.challenge, &signature, &proof[..16]]);
            ensure!(
                p.expected
                    .as_deref()
                    .is_some_and(|expected| bool::from(expected.ct_eq(hash.as_ref()))),
                "PIN mismatch"
            );
            self.attempts.lock().unwrap().remove(&p.ip);
            aws_lc_rs::signature::UnparsedPublicKey::new(
                &aws_lc_rs::signature::RSA_PKCS1_2048_8192_SHA256,
                key,
            )
            .verify(&proof[..16], &proof[16..])
            .map_err(|_| anyhow!("invalid client proof"))?;
            self.edit_trust(|trust| {
                let fp = fingerprint(&p.cert);
                let renamed = match p.name {
                    Some(name) => trust.names.insert(fp.clone(), name.clone()) != Some(name),
                    None => trust.names.remove(&fp).is_some(),
                };
                trust.paired_certs.insert(fp) || renamed
            })?;
            return Ok(String::new());
        }
        bail!("unknown pairing step")
    }

    #[cfg(test)]
    fn expire_pending(&self) {
        if let Some(pair) = self.pending.lock().unwrap().as_mut()
            && let Some(since) = Instant::now().checked_sub(PAIR_TTL + Duration::from_secs(1))
        {
            pair.since = since;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_and_pairing_hashes_are_plain_sha256() {
        // FIPS 180-2 B.1: device fingerprints saved by earlier versions stay valid.
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(fingerprint(b"abc"), abc);
        assert_eq!(hex::encode(sha256(&[b"a", b"", b"bc"])), abc);
    }

    #[test]
    fn pairing_blocks_match_fips_197() -> Result<()> {
        // FIPS-197 C.1. Two equal blocks give equal ciphertext: each block on its own.
        let key = std::array::from_fn(|i| i as u8);
        let mut data = hex::decode("00112233445566778899aabbccddeeff".repeat(2))?;
        block(&key, &mut data, false)?;
        assert_eq!(
            hex::encode(&data),
            "69c4e0d86a7b0430d8cdb78070b4c55a".repeat(2)
        );
        block(&key, &mut data, true)?;
        assert_eq!(
            hex::encode(&data),
            "00112233445566778899aabbccddeeff".repeat(2)
        );
        assert!(block(&key, &mut data[..15], false).is_err());
        Ok(())
    }

    #[test]
    fn pairing_salt_requires_exactly_sixteen_decoded_bytes() {
        assert_eq!(pairing_salt(&"1a".repeat(16)).unwrap(), [0x1a; 16]);
        assert!(pairing_salt(&"1a".repeat(15)).is_err());
        assert!(pairing_salt(&"1a".repeat(17)).is_err());
        assert!(pairing_salt(&"xz".repeat(16)).is_err());
    }
    use anyhow::{Context, Result, anyhow};
    use std::{collections::HashMap, net::IpAddr, sync::Arc, thread::JoinHandle, time::Duration};

    #[test]
    fn trust_and_identity_survive_restarts_and_profile_lock_excludes_writers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let host = Identity::open(dir.path())?;
        assert!(Identity::open(dir.path()).is_err());
        let id = host.uuid();
        let pem = host.pem.clone();
        let client = fingerprint(b"test device");
        assert!(host.trust(&client, true)?);
        drop(host);

        let host = Identity::open(dir.path())?;
        assert_eq!(host.uuid(), id);
        assert_eq!(host.pem, pem);
        assert!(host.trusted(&client));
        assert!(host.trust(&client, false)?);
        drop(host);
        assert!(!Identity::open(dir.path())?.trusted(&client));
        Ok(())
    }

    #[test]
    fn an_address_stops_after_eight_pairing_attempts() {
        let mut attempts = HashMap::new();
        let ip = "203.0.113.8".parse().unwrap();
        for _ in 0..super::PAIR_LIMIT {
            assert!(super::allow_attempt(&mut attempts, ip));
        }
        assert!(!super::allow_attempt(&mut attempts, ip));
        assert!(super::allow_attempt(
            &mut attempts,
            "203.0.113.9".parse().unwrap()
        ));
    }

    #[test]
    fn addresses_of_one_ipv6_network_share_its_pairing_attempts() {
        let mut attempts = HashMap::new();
        for host in 0..u16::try_from(super::PAIR_LIMIT).unwrap() {
            let ip = format!("fd00:1:2:3::{host:x}").parse().unwrap();
            assert!(super::allow_attempt(&mut attempts, ip));
        }
        assert!(!super::allow_attempt(
            &mut attempts,
            "fd00:1:2:3:ffff::1".parse().unwrap()
        ));
        assert!(super::allow_attempt(
            &mut attempts,
            "fd00:1:2:4::1".parse().unwrap()
        ));
        // An IPv4 client seen through a dual-stack socket counts as its IPv4 address.
        let mapped: IpAddr = "::ffff:203.0.113.8".parse().unwrap();
        assert_eq!(
            super::pair_source(mapped),
            "203.0.113.8".parse::<IpAddr>().unwrap()
        );
    }

    #[test]
    fn new_pairing_sources_are_refused_once_the_window_holds_enough() {
        let mut attempts = HashMap::new();
        let source = |n: usize| IpAddr::from([10, 0, (n >> 8) as u8, n as u8]);
        for n in 0..super::PAIR_SOURCES {
            assert!(super::allow_attempt(&mut attempts, source(n)));
        }
        assert!(!super::allow_attempt(
            &mut attempts,
            source(super::PAIR_SOURCES)
        ));
        assert!(
            super::allow_attempt(&mut attempts, source(0)),
            "a known source still counts"
        );
        // Sources whose window has passed make room.
        let expired = Instant::now() - super::PAIR_WINDOW;
        attempts.values_mut().for_each(|entry| entry.1 = expired);
        assert!(super::allow_attempt(
            &mut attempts,
            source(super::PAIR_SOURCES)
        ));
        assert_eq!(attempts.len(), 1);
    }

    #[test]
    fn same_address_replaces_a_pending_pair_and_the_panel_can_reject_it() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let host = Arc::new(Identity::open(dir.path())?);
        let cert = client_cert()?;
        let salt = hex::encode([9u8; 16]);
        let (tx, rx) = std::sync::mpsc::channel();
        let pending = host.clone();
        let first_cert = cert.clone();
        let first_salt = salt.clone();
        let first = std::thread::spawn(move || {
            pending.pair(
                "203.0.113.10".parse().unwrap(),
                &request(&first_cert, &first_salt),
                &|id| {
                    let _ = tx.send(id);
                },
            )
        });
        let label = rx.recv_timeout(Duration::from_secs(5))?;
        let (id, device) = host.pending_request().unwrap();
        assert_eq!(label, id);
        assert!(device.starts_with("203.0.113.10 · "));
        assert!(host.pin("0123456789ABCDEF", "1234").is_err());

        let other = host.clone();
        let other_cert = cert.clone();
        let other_salt = salt.clone();
        let busy = std::thread::spawn(move || {
            other.pair(
                "203.0.113.11".parse().unwrap(),
                &request(&other_cert, &other_salt),
                &|_| {},
            )
        });
        assert!(busy.join().unwrap().is_err());

        let (tx2, rx2) = std::sync::mpsc::channel();
        let again = host.clone();
        let again_cert = cert.clone();
        let again_salt = salt;
        let second = std::thread::spawn(move || {
            again.pair(
                "203.0.113.10".parse().unwrap(),
                &request(&again_cert, &again_salt),
                &|id| {
                    let _ = tx2.send(id);
                },
            )
        });
        assert!(first.join().unwrap().is_err());
        let label2 = rx2.recv_timeout(Duration::from_secs(5))?;
        assert_ne!(label, label2);
        assert!(host.pin(&label, "1234").is_err());
        assert!(host.reject_pending(&label).is_err());
        assert_eq!(host.pending_request(), Some((label2.clone(), device)));
        host.reject_pending(&label2)?;
        assert!(second.join().unwrap().is_err());
        Ok(())
    }

    #[test]
    fn rejected_address_waits_while_other_addresses_can_pair() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let host = Arc::new(Identity::open(dir.path())?);
        let client = issued_cert()?;
        let salt = [4u8; 16];
        let squatter: IpAddr = "203.0.113.30".parse().unwrap();
        let (worker, label) = begin(&host, squatter, &client, &salt)?;
        host.reject_pending(&label)?;
        assert!(worker.join().unwrap().is_err());

        let again = host.pair(
            squatter,
            &request(&client.pem_hex, &hex::encode(salt)),
            &|_| panic!("a rejected address must not reach the panel"),
        );
        assert!(again.unwrap_err().to_string().contains("pairing busy"));

        let owner: IpAddr = "203.0.113.31".parse().unwrap();
        let (worker, label) = begin(&host, owner, &client, &salt)?;
        host.pin(&label, "1234")?;
        worker.join().unwrap()?;
        Ok(())
    }

    fn client_cert() -> Result<String> {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_RSA_SHA256)?;
        let mut params = rcgen::CertificateParams::new(vec!["moonlight".into()])?;
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "Moonlight");
        // Moonlight sends the certificate as hex-encoded PEM.
        Ok(hex::encode(params.self_signed(&key)?.pem()))
    }

    #[test]
    fn a_paired_device_keeps_the_name_it_gave_until_it_is_revoked() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let client = issued_cert()?;
        let device = fingerprint(&client.der);
        let salt = [1u8; 16];
        let ip: IpAddr = "203.0.113.20".parse().unwrap();
        let host = Arc::new(Identity::open(dir.path())?);
        let pair = |name: &str| -> Result<String> {
            let mut request = request(&client.pem_hex, &hex::encode(salt));
            request.insert("devicename".into(), name.into());
            let (worker, id) = ask(&host, ip, request)?;
            let label = host.pending_request().context("pending request")?.1;
            host.pin(&id, "1234")?;
            worker.join().unwrap()?;
            finish(&host, ip, &client, &aes_key(&salt, "1234"), [3u8; 16])?;
            Ok(label)
        };

        let label = pair("Rustylight · Mac\n\u{202e}<b>")?;
        assert!(label.starts_with("Rustylight · Macb · 203.0.113.20 · "));
        assert_eq!(host.client_names()[&device], "Rustylight · Macb");
        // Every Moonlight calls itself this.
        assert!(pair("roth")?.starts_with("203.0.113.20 · "));
        assert!(host.client_names().is_empty());

        pair("Rustylight · Mac")?;
        drop(host);
        let host = Identity::open(dir.path())?;
        assert_eq!(host.client_names()[&device], "Rustylight · Mac");
        assert!(host.trust(&device, false)?);
        assert!(host.client_names().is_empty());
        Ok(())
    }

    #[test]
    fn fixed_salt_and_pin_complete_pairing_and_the_other_paths_fail() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let host = Arc::new(Identity::open(dir.path())?);
        let client = issued_cert()?;
        let salt = [1u8; 16];
        let ip: IpAddr = "203.0.113.20".parse().unwrap();
        let (worker, label) = begin(&host, ip, &client, &salt)?;
        host.pin(&label, "1234")?;
        worker.join().unwrap()?;

        let foreign = host.pair(
            "203.0.113.21".parse().unwrap(),
            &step("clientchallenge", &hex::encode([0u8; 16])),
            &|_| {},
        );
        assert!(foreign.unwrap_err().to_string().contains("Expired pairing"));

        let wrong_order = host.pair(
            ip,
            &step("serverchallengeresp", &hex::encode([0u8; 32])),
            &|_| {},
        );
        assert!(
            wrong_order
                .unwrap_err()
                .to_string()
                .contains("pairing step")
        );

        let bad = finish(&host, ip, &client, &aes_key(&salt, "0000"), [3u8; 16]);
        assert!(bad.unwrap_err().to_string().contains("PIN mismatch"));
        assert!(!host.trusted(&fingerprint(&client.der)));

        let (worker, label) = begin(&host, ip, &client, &salt)?;
        host.pin(&label, "1234")?;
        worker.join().unwrap()?;
        let ok = finish(&host, ip, &client, &aes_key(&salt, "1234"), [3u8; 16])?;
        assert!(ok.is_empty());
        assert!(host.trusted(&fingerprint(&client.der)));

        let (worker, label) = begin(&host, ip, &client, &salt)?;
        host.pin(&label, "1234")?;
        worker.join().unwrap()?;
        host.expire_pending();
        let expired = host.pair(
            ip,
            &step("clientchallenge", &hex::encode([2u8; 16])),
            &|_| {},
        );
        assert!(expired.unwrap_err().to_string().contains("Expired pairing"));
        Ok(())
    }

    fn begin(
        host: &Arc<Identity>,
        ip: IpAddr,
        client: &Issued,
        salt: &[u8; 16],
    ) -> Result<(JoinHandle<Result<String>>, String)> {
        ask(host, ip, request(&client.pem_hex, &hex::encode(salt)))
    }

    fn ask(
        host: &Arc<Identity>,
        ip: IpAddr,
        request: HashMap<String, String>,
    ) -> Result<(JoinHandle<Result<String>>, String)> {
        let (tx, rx) = std::sync::mpsc::channel();
        let pending = host.clone();
        let worker = std::thread::spawn(move || {
            pending.pair(ip, &request, &|id| {
                let _ = tx.send(id);
            })
        });
        let label = rx.recv_timeout(Duration::from_secs(5))?;
        Ok((worker, label))
    }

    fn finish(
        host: &Identity,
        ip: IpAddr,
        client: &Issued,
        key: &[u8; 16],
        secret: [u8; 16],
    ) -> Result<String> {
        let mut challenge = [2u8; 16];
        super::block(key, &mut challenge, false)?;
        let mut plain = xml_bytes(&host.pair(
            ip,
            &step("clientchallenge", &hex::encode(challenge)),
            &|_| {},
        )?)?;
        super::block(key, &mut plain, true)?;
        ensure_len(&plain, 48)?;
        let mut digest = super::sha256(&[&plain[32..48], &client.signature, &secret])
            .as_ref()
            .to_vec();
        super::block(key, &mut digest, false)?;
        host.pair(
            ip,
            &step("serverchallengeresp", &hex::encode(digest)),
            &|_| {},
        )?;
        let mut signature = vec![0u8; client.key.public_modulus_len()];
        client
            .key
            .sign(
                &aws_lc_rs::signature::RSA_PKCS1_SHA256,
                &aws_lc_rs::rand::SystemRandom::new(),
                &secret,
                &mut signature,
            )
            .map_err(|_| anyhow!("client signature"))?;
        let mut proof = secret.to_vec();
        proof.extend(signature);
        host.pair(
            ip,
            &step("clientpairingsecret", &hex::encode(proof)),
            &|_| {},
        )
    }

    fn aes_key(salt: &[u8; 16], pin: &str) -> [u8; 16] {
        super::sha256(&[salt, pin.as_bytes()]).as_ref()[..16]
            .try_into()
            .unwrap()
    }

    fn xml_bytes(body: &str) -> Result<Vec<u8>> {
        let start = body.find('>').context("pairing reply")? + 1;
        let end = body.rfind('<').context("pairing reply")?;
        Ok(hex::decode(&body[start..end])?)
    }

    fn ensure_len(bytes: &[u8], len: usize) -> Result<()> {
        if bytes.len() == len {
            Ok(())
        } else {
            Err(anyhow!("pairing reply length"))
        }
    }

    struct Issued {
        pem_hex: String,
        der: Vec<u8>,
        signature: Vec<u8>,
        key: aws_lc_rs::signature::RsaKeyPair,
    }

    fn issued_cert() -> Result<Issued> {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_RSA_SHA256)?;
        let mut params = rcgen::CertificateParams::new(vec!["moonlight".into()])?;
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "Moonlight");
        let pem = params.self_signed(&key)?.pem();
        let der = super::der(pem.as_bytes())?;
        let signature = super::certificate(&der)?.0;
        let pair = aws_lc_rs::signature::RsaKeyPair::from_pkcs8(&key.serialize_der())
            .map_err(|_| anyhow!("client key"))?;
        Ok(Issued {
            pem_hex: hex::encode(pem),
            der,
            signature,
            key: pair,
        })
    }

    fn step(name: &str, value: &str) -> std::collections::HashMap<String, String> {
        // Moonlight sends its shared uniqueid with every pairing step.
        std::collections::HashMap::from([
            ("uniqueid".into(), "0123456789ABCDEF".into()),
            (name.into(), value.into()),
        ])
    }

    fn request(cert: &str, salt: &str) -> std::collections::HashMap<String, String> {
        std::collections::HashMap::from([
            ("uniqueid".into(), "0123456789ABCDEF".into()),
            ("phrase".into(), "getservercert".into()),
            ("clientcert".into(), cert.into()),
            ("salt".into(), salt.into()),
        ])
    }
}
