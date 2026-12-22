use super::*;

impl State {
    pub(super) fn http(
        self: &Arc<Self>,
        sock: &mut impl Write,
        req: Request,
        peer: IpAddr,
        local: IpAddr,
        cert: Option<&str>,
    ) -> Result<()> {
        ensure!(
            matches!(req.version.as_str(), "HTTP/1.0" | "HTTP/1.1") && req.method == "GET",
            "expected HTTP GET"
        );
        let (path, query) = req.target.split_once('?').unwrap_or((&req.target, ""));
        let params = url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect::<HashMap<_, _>>();
        let trusted = cert.is_some_and(|fp| self.identity.trusted(fp));
        if self.stopped.load(Ordering::Acquire) {
            return Ok(());
        }
        let client = cert.filter(|_| trusted);
        let result = if path == "/appasset" {
            match self.app_asset(&params, client) {
                Ok(png) => return wire::http_ok(sock, "image/png", &png),
                Err(error) => Err(error),
            }
        } else {
            self.http_body(path, &params, client, peer, local)
        };
        match result {
            Ok(xml) => wire::http_xml(sock, 200, &xml, "OK"),
            Err(err) => {
                let msg = err.to_string();
                let route = match path {
                    "/launch" => Some("/launch"),
                    "/resume" => Some("/resume"),
                    "/pair" => Some("/pair"),
                    "/applist" => Some("/applist"),
                    "/restart" => Some("/restart"),
                    "/sleep" => Some("/sleep"),
                    _ => None,
                };
                match route.map(|route| (route, self.refusals.admit(peer, route, Instant::now()))) {
                    Some((route, Some(suppressed))) => tracing::warn!(
                        route,
                        %peer,
                        reason = %msg,
                        suppressed,
                        "GameStream request refused"
                    ),
                    Some((_, None)) => tracing::debug!("GameStream {path} from {peer}: {msg}"),
                    None => tracing::debug!("GameStream {path}: {msg}"),
                }
                wire::http_xml(
                    sock,
                    if !trusted && path != "/pair" {
                        401
                    } else if err.is::<WrongOwner>() {
                        599 // Moonlight's status code for trying to quit another client's app.
                    } else {
                        400
                    },
                    if path == "/pair" {
                        "<paired>0</paired>"
                    } else {
                        ""
                    },
                    &msg,
                )
            }
        }
    }

    fn app_asset(&self, params: &HashMap<String, String>, client: Option<&str>) -> Result<Vec<u8>> {
        const MAX_COVER_BYTES: usize = 512 * 1024;
        const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
        ensure!(client.is_some(), "pair this client first");
        let app_id: i32 = params
            .get("appid")
            .context("missing application ID")?
            .parse()?;
        ensure!(
            params
                .get("AssetType")
                .or_else(|| params.get("assetType"))
                .is_some_and(|v| v == "2")
                && params
                    .get("AssetIdx")
                    .or_else(|| params.get("assetIdx"))
                    .is_some_and(|v| v == "0"),
            "unsupported application asset"
        );
        ensure!(
            self.apps
                .read()
                .unwrap()
                .iter()
                .any(|app| app.id() == app_id),
            "unknown application"
        );
        ensure!(
            fs::symlink_metadata(&self.cover_dir)
                .context("application covers unavailable")?
                .is_dir(),
            "application covers directory must be local to the profile"
        );
        let path = self.cover_dir.join(format!("{app_id}.png"));
        let metadata = fs::symlink_metadata(&path).context("application cover unavailable")?;
        ensure!(
            metadata.is_file(),
            "application cover must be a regular PNG file"
        );
        ensure!(
            metadata.len() <= MAX_COVER_BYTES as u64,
            "application cover is too large"
        );
        let mut png = Vec::new();
        File::open(path)
            .context("application cover unavailable")?
            .take(MAX_COVER_BYTES as u64 + 1)
            .read_to_end(&mut png)
            .context("could not read application cover")?;
        ensure!(
            png.len() <= MAX_COVER_BYTES,
            "application cover is too large"
        );
        ensure!(
            png.starts_with(PNG_SIGNATURE),
            "application cover is not a PNG"
        );
        Ok(png)
    }
    fn http_body(
        self: &Arc<Self>,
        path: &str,
        params: &HashMap<String, String>,
        client: Option<&str>,
        peer: IpAddr,
        local: IpAddr,
    ) -> Result<String> {
        match path {
            "/serverinfo" => Ok(self.server_info(
                local,
                client,
                self.private_peer(peer, Some(local)),
                peer == local,
            )),
            "/pair" => {
                ensure!(
                    self.private_peer(peer, Some(local)),
                    "Pair on LAN or VPN first"
                );
                let body = if params.get("phrase").map(String::as_str) == Some("pairchallenge") {
                    ensure!(client.is_some(), "client certificate is not paired");
                    String::new()
                } else {
                    self.identity.pair(peer, params, self.notify.as_ref())?
                };
                Ok(format!("<paired>1</paired>{body}"))
            }
            _ => {
                let owner = client.context("pair this client first")?;
                match path {
                    "/applist" => {
                        let hdr =
                            u8::from((self.codecs)(Some(owner)).contains(&VideoFormat::HevcMain10));
                        Ok(self.apps.read().unwrap().iter().map(|app| {
                        let title = wire::escape(&app.title);
                        let id = app.id();
                        format!("<App><AppTitle>{title}</AppTitle><ID>{id}</ID><IsHdrSupported>{hdr}</IsHdrSupported></App>")
                    }).collect())
                    }
                    "/launch" | "/resume" => {
                        self.request_session(path == "/resume", params, owner, peer, local)
                    }
                    "/cancel" => {
                        self.end_owned_session(owner)?;
                        Ok("<cancel>1</cancel>".into())
                    }
                    "/unpair" => {
                        self.revoke(owner)?;
                        Ok("<unpair>1</unpair>".into())
                    }
                    "/restart" => {
                        ensure!(
                            self.offered_extensions(owner) & crate::extensions::REMOTE_RESTART != 0,
                            "this host does not let paired devices restart it"
                        );
                        let restart = self.restart.read().unwrap().clone();
                        restart.context("this host cannot restart its computer")?(owner)?;
                        Ok("<restart>1</restart>".into())
                    }
                    "/sleep" => {
                        ensure!(
                            self.offered_extensions(owner) & crate::extensions::REMOTE_SLEEP != 0,
                            "this host does not let paired devices put it to sleep"
                        );
                        let sleep = self.sleep.read().unwrap().clone();
                        let sleep = sleep.context("this host cannot put its computer to sleep")?;
                        // A stream of another device goes on: it is refused as `/cancel` is. The
                        // session of this one ends first, so that its displays are put back.
                        self.end_owned_session(owner)?;
                        sleep(owner)?;
                        Ok("<sleep>1</sleep>".into())
                    }
                    _ => bail!("unknown GameStream route"),
                }
            }
        }
    }

    fn server_info(
        &self,
        local: IpAddr,
        client: Option<&str>,
        private: bool,
        same_machine: bool,
    ) -> String {
        let visible = private || client.is_some();
        let session = if visible || same_machine {
            self.session.lock().unwrap().as_ref().map(|s| {
                (
                    s.app,
                    client.is_some_and(|c| c != s.owner),
                    s.suspended_until.is_some(),
                )
            })
        } else {
            None
        };
        let (app, elsewhere, suspended) = session.unwrap_or_default();
        let current = if visible { app } else { 0 };
        let codecs = (self.codecs)(client);
        let hevc = codecs.contains(&VideoFormat::Hevc);
        let mask = u32::from(codecs.contains(&VideoFormat::H264))
            | (u32::from(hevc) << 8)
            | (u32::from(codecs.contains(&VideoFormat::HevcMain10)) << 9)
            | (u32::from(codecs.contains(&VideoFormat::Av1)) << 16)
            | (u32::from(codecs.contains(&VideoFormat::Hevc444)) << 19);
        let suffix = if current == 0 { "FREE" } else { "BUSY" };
        let mac = client.and_then(|_| crate::net::local_mac(local));
        let mut audio = client.map_or_else(String::new, |owner| {
            format!(
                "<RustyshineMaxAudioChannels>{}</RustyshineMaxAudioChannels><RustyshineExtensions>{}</RustyshineExtensions><RustyshineSessionElsewhere>{}</RustyshineSessionElsewhere>",
                self.audio_layout(owner).channels(),
                self.offered_extensions(owner),
                u8::from(elsewhere),
            )
        });
        if same_machine {
            audio.push_str(if session.is_some() {
                "<RustyshineLocalBusy>1</RustyshineLocalBusy>"
            } else {
                "<RustyshineLocalBusy>0</RustyshineLocalBusy>"
            });
            // A device that left without ending its game may come back for a minute.
            // Setup waits that minute out; a stream that runs it does not wait for.
            audio.push_str(if suspended {
                "<RustyshineLocalSuspended>1</RustyshineLocalSuspended>"
            } else {
                "<RustyshineLocalSuspended>0</RustyshineLocalSuspended>"
            });
        }
        if client.is_none()
            && private
            && let Some((panel, expires)) = self.panel.read().unwrap().as_ref()
            && std::time::Instant::now() < *expires
        {
            audio.push_str(&format!(
                "<RustyshinePanel>https://{}</RustyshinePanel>",
                wire::escape(panel)
            ));
        }
        // LocalIP is reserved for IPv4 by Moonlight. Its IPv6 address comes from the connection or mDNS.
        let local_ipv4 = match local {
            IpAddr::V4(ip) => ip,
            IpAddr::V6(_) => Ipv4Addr::LOCALHOST,
        };
        format!(
            concat!(
                "<hostname>{}</hostname><appversion>7.1.431.-1</appversion><GfeVersion>3.23.0.74</GfeVersion>",
                "<uniqueid>{}</uniqueid><HttpsPort>{}</HttpsPort><ExternalPort>{}</ExternalPort>",
                "<mac>{}</mac><LocalIP>{}</LocalIP>",
                "<ServerCodecModeSupport>{}</ServerCodecModeSupport><MaxLumaPixelsHEVC>{}</MaxLumaPixelsHEVC>",
                "<RustyshineUtf8Text>{}</RustyshineUtf8Text>",
                "<PairStatus>{}</PairStatus><state>RUSTYSHINE_SERVER_{}</state><currentgame>{}</currentgame>{}"
            ),
            wire::escape(&self.name),
            self.identity.uuid(),
            self.base - 5,
            self.base,
            mac.as_deref().unwrap_or("00:00:00:00:00:00"),
            local_ipv4,
            mask,
            if hevc { 8294400 } else { 0 },
            u8::from(self.unicode_input.load(Ordering::Acquire)),
            u8::from(client.is_some()),
            suffix,
            current,
            audio,
        )
    }
}

/// Refused GameStream requests worth a warning. One line per address and route a
/// minute keeps a LAN host that repeats a request from flushing the rotating log.
#[derive(Default)]
pub(super) struct RefusalLog(Mutex<HashMap<(IpAddr, &'static str), Refusals>>);

struct Refusals {
    logged: Instant,
    suppressed: u32,
}

const REFUSAL_INTERVAL: Duration = Duration::from_secs(60);
/// Beyond this many recent sources the rest are refused silently, so the map stays small.
const REFUSAL_SOURCES: usize = 256;

impl RefusalLog {
    /// Whether to log this refusal now, and how many from the same source were skipped.
    pub(super) fn admit(&self, peer: IpAddr, route: &'static str, now: Instant) -> Option<u32> {
        let mut recent = self.0.lock().unwrap();
        if let Some(entry) = recent.get_mut(&(peer, route)) {
            if now.duration_since(entry.logged) < REFUSAL_INTERVAL {
                entry.suppressed = entry.suppressed.saturating_add(1);
                return None;
            }
            let suppressed = std::mem::take(&mut entry.suppressed);
            entry.logged = now;
            return Some(suppressed);
        }
        recent.retain(|_, entry| now.duration_since(entry.logged) < REFUSAL_INTERVAL);
        if recent.len() >= REFUSAL_SOURCES {
            return None;
        }
        recent.insert(
            (peer, route),
            Refusals {
                logged: now,
                suppressed: 0,
            },
        );
        Some(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_refusals_are_logged_once_a_minute_with_a_count() {
        let log = RefusalLog::default();
        let start = Instant::now();
        let peer: IpAddr = "192.0.2.7".parse().unwrap();
        assert_eq!(log.admit(peer, "/launch", start), Some(0));
        for _ in 0..5 {
            assert_eq!(log.admit(peer, "/launch", start), None);
        }
        // Another route and another address are logged on their own.
        assert_eq!(log.admit(peer, "/pair", start), Some(0));
        assert_eq!(
            log.admit("192.0.2.8".parse().unwrap(), "/launch", start),
            Some(0)
        );
        assert_eq!(
            log.admit(peer, "/launch", start + REFUSAL_INTERVAL),
            Some(5)
        );
    }

    #[test]
    fn refusal_log_stays_bounded() {
        let log = RefusalLog::default();
        let start = Instant::now();
        for host in 0..REFUSAL_SOURCES as u32 {
            let peer = IpAddr::from(std::net::Ipv4Addr::from(0xC000_0200 + host));
            assert_eq!(log.admit(peer, "/pair", start), Some(0));
        }
        let late: IpAddr = "198.51.100.1".parse().unwrap();
        assert_eq!(log.admit(late, "/pair", start), None);
        assert_eq!(log.0.lock().unwrap().len(), REFUSAL_SOURCES);
        // Old sources expire and make room.
        assert_eq!(log.admit(late, "/pair", start + REFUSAL_INTERVAL), Some(0));
    }
}
