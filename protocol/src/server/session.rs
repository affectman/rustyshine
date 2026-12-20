use super::*;

/// How old an unfinished handshake must be before its own client may replace it.
pub(super) const ABANDONED_HANDSHAKE: Duration = Duration::from_secs(5);

fn parse_flag(value: Option<&String>, error: &'static str) -> Result<Option<bool>> {
    match value.map(String::as_str) {
        None => Ok(None),
        Some("0") => Ok(Some(false)),
        Some("1") => Ok(Some(true)),
        _ => bail!(error),
    }
}

struct WireOptions {
    key: [u8; 16],
    key_id: u32,
    play_audio_on_host: Option<bool>,
    audio: AudioOffer,
}

fn parse_wire_options(
    params: &HashMap<String, String>,
    audio_max: AudioLayout,
) -> Result<WireOptions> {
    let audio = AudioOffer::parse(params, audio_max)?;
    let key = hex::decode(params.get("rikey").context("missing session key")?)?
        .try_into()
        .map_err(|_| anyhow!("invalid session key length"))?;
    // Different clients serialize the same 32-bit key ID as signed or unsigned.
    let key_id: i64 = params.get("rikeyid").context("missing key ID")?.parse()?;
    ensure!(
        (i32::MIN as i64..=u32::MAX as i64).contains(&key_id),
        "invalid key ID"
    );
    let play_audio_on_host = parse_flag(
        params.get("localAudioPlayMode"),
        "invalid localAudioPlayMode",
    )?;
    Ok(WireOptions {
        key,
        key_id: key_id as u32,
        play_audio_on_host,
        audio,
    })
}

#[cfg(fuzzing)]
pub(crate) fn check_launch_fields(params: &HashMap<String, String>, audio_max: AudioLayout) {
    if parse_flag(params.get("hdrMode"), "invalid HDR mode").is_err() {
        return;
    }
    if let Ok(options) = parse_wire_options(params, audio_max) {
        let original = params["rikeyid"].parse::<i64>().unwrap();
        assert!((i64::from(i32::MIN)..=i64::from(u32::MAX)).contains(&original));
        assert_eq!(options.key_id, original as u32);
        assert!(
            options
                .audio
                .requested
                .is_none_or(|layout| layout <= audio_max)
        );
        assert_eq!(
            options.play_audio_on_host,
            params.get("localAudioPlayMode").map(|value| value == "1")
        );
    }
}

impl State {
    pub(super) fn revoke(&self, fp: &str) -> Result<bool> {
        // Keep the same lock order as launch so revocation cannot race with a new session.
        let current = self.session.lock().unwrap();
        let changed = self.identity.trust(fp, false)?;
        let generation = current.as_ref().filter(|s| s.owner == fp).map(|s| {
            s.stop.store(true, Ordering::Release);
            s.generation
        });
        drop(current);
        if let Some(generation) = generation {
            self.stop(generation);
            self.wait_for_end(generation)?;
        }
        Ok(changed)
    }

    pub(super) fn offered_extensions(&self, owner: &str) -> u32 {
        let policy = self.extension_policy.read().unwrap().clone();
        self.resolve_extensions(owner, policy.as_ref())
    }

    pub(super) fn resolve_extensions(&self, owner: &str, policy: &ExtensionPolicy) -> u32 {
        let mut mask = policy(owner) & crate::extensions::KNOWN;
        if !self.takeover.load(Ordering::Acquire) {
            mask &= !crate::extensions::SESSION_TAKEOVER;
        }
        mask
    }

    pub(super) fn audio_layout(&self, owner: &str) -> AudioLayout {
        (self.audio_capabilities.read().unwrap())(owner)
    }

    pub(super) fn end_owned_session(&self, owner: &str) -> Result<Option<i32>> {
        let current = self.session.lock().unwrap();
        let Some(session) = current.as_ref() else {
            return Ok(None);
        };
        ensure!(session.owner == owner, WrongOwner);
        let generation = session.generation;
        let app = session.app;
        drop(current);
        self.stop(generation);
        self.wait_for_end(generation)?;
        Ok(Some(app))
    }

    pub(super) fn request_session(
        self: &Arc<Self>,
        resume: bool,
        params: &HashMap<String, String>,
        owner: &str,
        peer: IpAddr,
        local: IpAddr,
    ) -> Result<String> {
        ensure!(
            self.explicit_link_local(peer, Some(local))
                || (!matches!(local, IpAddr::V6(ip) if ip.is_unicast_link_local())
                    && !matches!(peer, IpAddr::V6(ip) if ip.is_unicast_link_local())),
            "Select a specific IPv6 interface address for link-local streaming"
        );
        let takeover = resume
            && params.get("rsTakeover").map(String::as_str) == Some("1")
            && self.offered_extensions(owner) & crate::extensions::SESSION_TAKEOVER != 0;
        let previous = if resume {
            let slot = self.session.lock().unwrap();
            slot.as_ref()
                .context("no session to resume")
                .and_then(|session| {
                    ensure!(session.owner == owner || takeover, WrongOwner);
                    Ok(Some((session.generation, session.app)))
                })
        } else {
            Ok(None)
        };
        let requested_app = if resume {
            previous.as_ref().ok().and_then(|s| s.map(|(_, app)| app))
        } else {
            params.get("appid").and_then(|value| value.parse().ok())
        };
        (self.check_session)(requested_app)?;
        let hdr = parse_flag(params.get("hdrMode"), "invalid HDR mode")?;
        ensure!(
            hdr != Some(true) || (self.codecs)(Some(owner)).contains(&VideoFormat::HevcMain10),
            "HDR10 is unavailable on the selected display or encoder"
        );
        let WireOptions {
            key,
            key_id,
            play_audio_on_host,
            audio,
        } = parse_wire_options(params, self.audio_layout(owner))?;
        let previous = previous?;
        let app = if let Some((_, app)) = previous {
            app
        } else {
            let app = params
                .get("appid")
                .context("missing application ID")?
                .parse()?;
            ensure!(
                self.apps.read().unwrap().iter().any(|a| a.id() == app),
                "unknown application"
            );
            app
        };
        let options = LaunchOptions {
            app,
            key,
            key_id,
            play_audio_on_host,
            audio,
            hdr,
        };
        self.launch(owner, peer, options, previous.map(|(id, _)| id), takeover)?;
        let tag = if resume { "resume" } else { "gamesession" };
        // A zone index belongs to the client. It can reuse the scoped peer of HTTPS.
        Ok(format!(
            "<{tag}>1</{tag}><sessionUrl0>{}://{}</sessionUrl0>",
            if self.direct { "rtspenc" } else { "rtsp" },
            SocketAddr::new(local, self.base + 21)
        ))
    }

    fn launch(
        self: &Arc<Self>,
        owner: &str,
        peer: IpAddr,
        options: LaunchOptions,
        previous: Option<u64>,
        takeover: bool,
    ) -> Result<()> {
        let mut slot = self.session.lock().unwrap();
        ensure!(
            self.identity.trusted(owner) && !self.stopped.load(Ordering::Acquire),
            "host closed or client revoked"
        );
        // A handshake this client gave up before PLAY keeps its ports until the 30-second
        // watchdog. The same client asking again replaces it instead of being refused.
        // A handshake takes well under a second, so a younger one is still running and a
        // repeated request is a duplicate that must stay Busy.
        let abandoned = slot
            .as_ref()
            .filter(|s| {
                s.owner == owner
                    && s.sockets.is_some()
                    && s.suspended_until.is_none()
                    && !s.closing
                    && !s.resuming
                    && s.created.elapsed() >= ABANDONED_HANDSHAKE
            })
            .map(|s| (s.generation, s.play_audio_on_host));
        let mut previous = previous;
        if let Some((generation, _)) = abandoned {
            self.remove_session(&mut slot);
            if previous == Some(generation) {
                previous = None;
            }
        }
        let replaced_owner = if let Some(id) = previous {
            let session = slot
                .as_mut()
                .filter(|s| s.generation == id)
                .context("reservation expired or replaced")?;
            ensure!(
                session.owner == owner || (takeover && self.takeover.load(Ordering::Acquire)),
                WrongOwner
            );
            ensure!(
                !session.closing && !session.resuming,
                "session is ending or resuming"
            );
            if session.suspended_until.is_none() {
                ensure!(
                    session.sockets.is_none(),
                    "session has not started streaming"
                );
                session.resuming = true;
                // The old control socket must send the handoff notice before relinquishing its
                // port. Keep ownership unchanged until the replacement reserves those ports.
                session
                    .moved
                    .store(session.owner != owner, Ordering::Release);
                session.stop.store(true, Ordering::Release);
                slot = self
                    .changed
                    .wait_timeout_while(slot, Duration::from_secs(4), |s| {
                        s.as_ref()
                            .is_some_and(|v| v.generation == id && v.suspended_until.is_none())
                    })
                    .unwrap()
                    .0;
                let session = slot
                    .as_mut()
                    .filter(|s| s.generation == id)
                    .context("session could not suspend")?;
                session.resuming = false;
                session.moved.store(false, Ordering::Release);
            }
            let session = slot.as_ref().unwrap();
            ensure!(
                !session.closing
                    && session
                        .suspended_until
                        .is_some_and(|until| until > Instant::now()),
                "reservation expired or replaced"
            );
            ensure!(
                self.identity.trusted(owner) && !self.stopped.load(Ordering::Acquire),
                "host closed or client revoked"
            );
            (session.owner != owner).then(|| (id, session.owner.clone()))
        } else {
            ensure!(slot.is_none(), "host already has an active session");
            None
        };
        let sockets = media::Sockets::bind(self.bind, self.base)?;
        ensure!(
            replaced_owner.is_none() || self.takeover.load(Ordering::Acquire),
            WrongOwner
        );
        let generation = self.generation.fetch_add(1, Ordering::Relaxed);
        let stop = Arc::new(AtomicBool::new(false));
        // Older clients omit the field on resume. A fresh launch without it
        // retains the existing local playback behaviour.
        let play_audio_on_host = options.play_audio_on_host.unwrap_or_else(|| {
            abandoned
                .map(|(_, play)| play)
                .or_else(|| slot.as_ref().map(|s| s.play_audio_on_host))
                .unwrap_or(true)
        });
        *slot = Some(Session {
            generation,
            owner: owner.into(),
            peer,
            app: options.app,
            key: options.key,
            key_id: options.key_id,
            play_audio_on_host,
            audio: options.audio,
            hdr: options.hdr,
            native_pointers: false,
            token: uuid::Uuid::new_v4().simple().to_string(),
            video_ping: ping_payload(),
            audio_ping: ping_payload(),
            connect_data: (uuid::Uuid::new_v4().as_u128() as u32).max(1),
            sockets: Some(sockets),
            negotiated: None,
            rtsp_sequence: 0,
            created: Instant::now(),
            setup: 0,
            closing: false,
            resuming: false,
            suspended_until: None,
            clipboard: ClipboardSession::new(stop.clone()),
            stop,
            moved: Arc::new(AtomicBool::new(false)),
        });
        if let Some((generation, from)) = replaced_owner {
            tracing::info!("The session moved to another paired device");
            self.events.send(SessionEvent::OwnerChanged {
                generation,
                from,
                to: owner.into(),
            })?;
        }
        self.events.send(SessionEvent::Reserved {
            generation,
            previous,
        })?;
        self.changed.notify_all();
        Ok(())
    }
    pub(super) fn expire_abandoned_handshakes(&self) {
        let mut slot = self.session.lock().unwrap();
        while !self.stopped.load(Ordering::Acquire) {
            let deadline = slot.as_ref().and_then(|s| {
                s.suspended_until.or_else(|| {
                    s.sockets
                        .as_ref()
                        .map(|_| s.created + Duration::from_secs(30))
                })
            });
            let Some(deadline) = deadline else {
                slot = self.changed.wait(slot).unwrap();
                continue;
            };
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.remove_session(&mut slot);
            } else {
                slot = self.changed.wait_timeout(slot, remaining).unwrap().0;
            }
        }
    }
    pub(super) fn stop(&self, generation: u64) {
        let mut lock = self.session.lock().unwrap();
        let mut clipboard = None;
        if let Some(s) = lock.as_mut().filter(|s| s.generation == generation) {
            s.closing = true;
            s.stop.store(true, Ordering::Release);
            clipboard = Some(s.clipboard.clone());
            if s.sockets.is_some() || s.suspended_until.is_some() {
                self.remove_session(&mut lock);
            }
        }
        // The clipboard takes its own lock and calls the provider: release the session first.
        drop(lock);
        if let Some(clipboard) = clipboard {
            clipboard.invalidate();
        }
    }
    pub(super) fn wait_for_end(&self, id: u64) -> Result<()> {
        let (lock, _) = self
            .changed
            .wait_timeout_while(self.session.lock().unwrap(), Duration::from_secs(3), |s| {
                s.as_ref().is_some_and(|v| v.generation == id)
            })
            .unwrap();
        ensure!(
            !lock.as_ref().is_some_and(|v| v.generation == id),
            "previous media session is stopping"
        );
        Ok(())
    }
    pub(super) fn finished(&self, generation: u64) {
        let mut slot = self.session.lock().unwrap();
        let mut clipboard = None;
        if let Some(session) = slot
            .as_mut()
            .filter(|s| s.generation == generation && s.suspended_until.is_none())
        {
            clipboard = Some(session.clipboard.clone());
            session.stop.store(true, Ordering::Release);
            if session.closing {
                self.remove_session(&mut slot);
            } else {
                session.suspended_until = Some(Instant::now() + Duration::from_secs(60));
                let _ = self.events.send(SessionEvent::Interrupted {
                    generation,
                    resuming: session.resuming,
                });
                self.changed.notify_all();
            }
        }
        drop(slot);
        if let Some(clipboard) = clipboard {
            clipboard.invalidate();
        }
    }

    fn remove_session(&self, slot: &mut Option<Session>) {
        if let Some(generation) = slot.take().map(|session| session.generation) {
            let _ = self.events.send(SessionEvent::Stopped { generation });
            self.changed.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_key_id_accepts_both_wire_spellings_of_the_same_bits() {
        let mut params = HashMap::from([("rikey".into(), "00".repeat(16))]);
        for key_id in ["-1", "4294967295"] {
            params.insert("rikeyid".into(), key_id.into());
            assert_eq!(
                parse_wire_options(&params, AudioLayout::Stereo)
                    .unwrap()
                    .key_id,
                u32::MAX
            );
        }
        for key_id in ["-2147483649", "4294967296"] {
            params.insert("rikeyid".into(), key_id.into());
            assert!(parse_wire_options(&params, AudioLayout::Stereo).is_err());
        }
    }
}
