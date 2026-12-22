use super::*;
use subtle::ConstantTimeEq;

/// The headers and the body of a successful RTSP reply.
type Reply = (String, String);

/// What the host says about the session's owner. It is asked before the session lock
/// is taken: a platform probe may briefly contact a driver, and a policy callback may
/// lock host settings. Each answer is used only if the session is still the same.
struct Probe {
    /// The generation and the owner of the session the answers are about.
    session: Option<(u64, String)>,
    codecs: Vec<VideoFormat>,
    controller_sensors: bool,
    native_pointers: bool,
    /// The extension policy and the mask it gives the owner. Asked for PLAY only.
    offered: Option<(Arc<ExtensionPolicy>, u32)>,
}

impl State {
    /// The experiments the host settings chose, or that the environment turns on.
    fn experiments(&self) -> StreamExperiments {
        let chosen = *self.experiments.read().unwrap();
        StreamExperiments {
            reference_invalidation: chosen.reference_invalidation,
            video_pacing: chosen.video_pacing || media::video_pacing_from_environment(),
            realtime_threads: chosen.realtime_threads,
            segmented_send: chosen.segmented_send || media::segmented_send_from_environment(),
            traffic_priority: chosen.traffic_priority || media::traffic_priority_from_environment(),
        }
    }

    pub(super) fn rtsp(
        self: &Arc<Self>,
        sock: &mut impl Write,
        req: Request,
        peer: IpAddr,
    ) -> Result<()> {
        self.rtsp_checked(sock, req, peer, None)
    }

    pub(super) fn rtsp_checked(
        self: &Arc<Self>,
        sock: &mut impl Write,
        req: Request,
        peer: IpAddr,
        security: Option<(u64, u32)>,
    ) -> Result<()> {
        let seq = req
            .headers
            .get("cseq")
            .context("missing CSeq")?
            .parse::<u32>()?;
        let probe = self.probe(&req, peer);
        let mut lock = self.session.lock().unwrap();
        let Some(s) = lock
            .as_mut()
            .filter(|s| s.peer == peer && !s.stop.load(Ordering::Acquire))
        else {
            drop(lock);
            ensure!(security.is_none(), "Expired encrypted RTSP session");
            return wire::rtsp_reply(sock, seq, 454, "", "");
        };
        if let Some((generation, sequence)) = security {
            ensure!(
                s.generation == generation && sequence > s.rtsp_sequence,
                "Stale encrypted RTSP request"
            );
            s.rtsp_sequence = sequence;
        }
        if req.version != "RTSP/1.0" {
            return wire::rtsp_reply(sock, seq, 400, "", "");
        }
        let result = self.respond(s, &req, probe);
        let failed_generation = if s.stop.load(Ordering::Acquire) && result.is_err() {
            Some(s.generation)
        } else {
            None
        };
        drop(lock);
        if let Some(id) = failed_generation {
            self.finished(id);
        }
        match result {
            Ok((headers, body)) => wire::rtsp_reply(sock, seq, 200, &headers, &body),
            Err(e) => {
                tracing::warn!("RTSP {} failed: {e}", req.method);
                wire::rtsp_reply(sock, seq, 400, "", "")
            }
        }
    }

    fn probe(&self, req: &Request, peer: IpAddr) -> Probe {
        // Some platform probes may briefly contact a driver. Session cancellation and
        // reconnect must not wait for that operation while holding the session lock.
        let probing = matches!(req.method.as_str(), "DESCRIBE" | "ANNOUNCE");
        let playing = req.method == "PLAY";
        let session = if probing || playing {
            self.session
                .lock()
                .unwrap()
                .as_ref()
                .filter(|s| s.peer == peer)
                .map(|s| (s.generation, s.owner.clone()))
        } else {
            None
        };
        let codecs = if probing {
            (self.codecs)(session.as_ref().map(|(_, owner)| owner.as_str()))
        } else {
            Vec::new()
        };
        let controller_sensors = req.method == "DESCRIBE" && (self.controller_sensors)();
        let native_pointers = req.method == "DESCRIBE"
            && session
                .as_ref()
                .is_some_and(|(_, owner)| (self.pointer_capabilities.read().unwrap())(owner));
        // Policy callbacks may lock host settings. Run the callback before
        // locking the session and use its result only for the same owner.
        let offered = session.as_ref().filter(|_| playing).map(|(_, owner)| {
            let policy = self.extension_policy.read().unwrap().clone();
            let mask = self.resolve_extensions(owner, policy.as_ref());
            (policy, mask)
        });
        Probe {
            session,
            codecs,
            controller_sensors,
            native_pointers,
            offered,
        }
    }

    /// Answer one request of the session's client.
    fn respond(self: &Arc<Self>, s: &mut Session, req: &Request, probe: Probe) -> Result<Reply> {
        let provided_token = req.headers.get("session");
        if let Some(value) = provided_token {
            let token = value.split(';').next().unwrap_or_default().trim();
            ensure!(
                bool::from(token.as_bytes().ct_eq(s.token.as_bytes())),
                "incorrect session token"
            );
        }
        let has_token = provided_token.is_some();
        match req.method.as_str() {
            "OPTIONS" => Ok((
                "Public: OPTIONS, DESCRIBE, SETUP, ANNOUNCE, PLAY\r\n".into(),
                String::new(),
            )),
            "DESCRIBE" => Ok(self.describe(s, &probe)),
            "SETUP" => self.setup(s, req, has_token),
            "ANNOUNCE" => self.announce(s, req, has_token, &probe.codecs),
            "PLAY" => self.play(s, has_token, probe),
            _ => bail!("unsupported RTSP method"),
        }
    }

    fn describe(&self, s: &mut Session, probe: &Probe) -> Reply {
        s.native_pointers = probe.native_pointers
            && probe
                .session
                .as_ref()
                .is_some_and(|(generation, _)| *generation == s.generation);
        let description = wire::description(
            &probe.codecs,
            probe.controller_sensors,
            s.native_pointers,
            self.direct,
            s.audio.max,
            s.audio.canonical,
        );
        // The codec and the encoder are not known yet. An encoder that cannot do it answers
        // the same request of the client with a keyframe.
        #[cfg(all(windows, feature = "nvenc-rfi"))]
        let description = if self.experiments().reference_invalidation {
            description + "a=x-nv-video[0].refPicInvalidation:1\r\n"
        } else {
            description
        };
        ("Content-Type: application/sdp\r\n".into(), description)
    }

    fn setup(&self, s: &mut Session, req: &Request, has_token: bool) -> Result<Reply> {
        let stream = req
            .target
            .split_once("streamid=")
            .context("missing stream ID")?
            .1
            .split('/')
            .next();
        let (flag, port) = match stream {
            Some("audio") => (1, self.base + 11),
            Some("video") => (2, self.base + 9),
            Some("control") => (4, self.base + 10),
            _ => bail!("unknown stream ID"),
        };
        ensure!(s.setup == 0 || has_token, "missing session token");
        s.setup |= flag;
        let binding = match flag {
            1 => ping_header(&s.audio_ping),
            2 => ping_header(&s.video_ping),
            _ => format!("X-SS-Connect-Data: {}\r\n", s.connect_data),
        };
        Ok((
            format!(
                "Session: {};timeout=90\r\nTransport: server_port={}\r\n{binding}",
                s.token, port
            ),
            String::new(),
        ))
    }

    fn announce(
        &self,
        s: &mut Session,
        req: &Request,
        has_token: bool,
        codecs: &[VideoFormat],
    ) -> Result<Reply> {
        ensure!(
            has_token && s.sockets.is_some() && s.setup == 7,
            "incomplete setup"
        );
        // A client announces its stream once per reservation. A second ANNOUNCE could
        // otherwise rewrite the agreed codec or turn encryption off before PLAY.
        ensure!(s.negotiated.is_none(), "stream already announced");
        let mut params = Negotiation::parse(&req.body)?;
        ensure!(
            s.hdr
                .is_none_or(|hdr| hdr == (params.video.video_format == VideoFormat::HevcMain10)),
            "HDR mode changed from launch to ANNOUNCE"
        );
        ensure!(
            params.audio_layout <= s.audio.max,
            "selected audio output does not support the requested layout"
        );
        ensure!(
            s.audio
                .requested
                .is_none_or(|layout| layout == params.audio_layout),
            "audio layout changed from launch to ANNOUNCE"
        );
        ensure!(
            codecs.contains(&params.video.video_format),
            "video codec unavailable on this host"
        );
        ensure!(
            !self.direct || (params.video_encrypted && params.audio_encrypted),
            "Direct streams require encrypted audio and video"
        );
        // A client may ask for it without an offer.
        params.video.many_references &= self.experiments().reference_invalidation;
        s.negotiated = Some(params);
        Ok((String::new(), String::new()))
    }

    fn play(self: &Arc<Self>, s: &mut Session, has_token: bool, probe: Probe) -> Result<Reply> {
        ensure!(has_token, "missing session token");
        if s.sockets.is_none() {
            return Ok((String::new(), String::new()));
        }
        let n = s.negotiated.as_ref().context("missing ANNOUNCE")?;
        let (policy, mask) = probe
            .session
            .filter(|(generation, owner)| *generation == s.generation && *owner == s.owner)
            .and(probe.offered)
            .context("session owner changed before PLAY")?;
        ensure!(
            Arc::ptr_eq(&policy, &self.extension_policy.read().unwrap()),
            "extension policy changed before PLAY"
        );
        let extensions = n.extensions & mask;
        let opts = media_options(
            s,
            n,
            extensions,
            self.experiments(),
            self.key_repeat.load(Ordering::Acquire),
        );
        if !n.session_id {
            tracing::warn!(
                "Client {} does not support binding UDP to the session (X-SS). Update Moonlight: without it, forged packets can disrupt the stream",
                s.peer
            );
        }
        let weak = Arc::downgrade(self);
        let generation = s.generation;
        let (input_tx, input) = crossbeam_channel::bounded(256);
        let pipes = media::start(
            s.sockets.take().unwrap(),
            opts,
            input_tx,
            s.stop.clone(),
            move || {
                if let Some(state) = weak.upgrade() {
                    state.finished(generation);
                }
            },
        );
        match pipes {
            Ok(pipes) => {
                if extensions & crate::extensions::BINARY_CLIPBOARD != 0 {
                    s.clipboard
                        .enable(extensions & crate::extensions::CLIPBOARD != 0);
                }
                self.events.send(SessionEvent::StreamsStarted {
                    generation,
                    owner: s.owner.clone(),
                    application_id: s.app,
                    play_audio_on_host: s.play_audio_on_host,
                    audio_layout: n.audio_layout,
                    video: n.video.clone(),
                    pipes,
                    input,
                })?;
                Ok((String::new(), String::new()))
            }
            Err(e) => {
                s.closing = true;
                s.stop.store(true, Ordering::Release);
                Err(e)
            }
        }
    }
}

/// What the media threads of a stream need from its session and its ANNOUNCE.
fn media_options(
    s: &Session,
    n: &Negotiation,
    extensions: u32,
    experiments: StreamExperiments,
    key_repeat: bool,
) -> media::Options {
    media::Options {
        generation: s.generation,
        input_epoch: Default::default(),
        peer: s.peer,
        key: s.key,
        key_id: s.key_id,
        mtu: n.mtu,
        video_fps: n.video.fps,
        video_bitrate: n.video.bitrate,
        min_fec: n.min_fec,
        fec_percent: Arc::new(20.into()),
        audio_ms: n.audio_ms,
        audio_layout: n.audio_layout,
        canonical_audio: s.audio.canonical == Some(n.audio_layout),
        audio_encrypted: n.audio_encrypted,
        video_encrypted: n.video_encrypted,
        video_ping: s.video_ping,
        audio_ping: s.audio_ping,
        connect_data: s.connect_data,
        session_id: n.session_id,
        hdr: n.video.video_format == VideoFormat::HevcMain10,
        native_pointers: s.native_pointers,
        key_repeat,
        extensions,
        moved: s.moved.clone(),
        #[cfg(all(windows, feature = "nvenc-rfi"))]
        reference_invalidation: n.video.many_references,
        video_pacing: experiments.video_pacing,
        realtime_threads: experiments.realtime_threads,
        segmented_send: experiments.segmented_send,
        video_priority: experiments.traffic_priority && n.video_priority,
        audio_priority: experiments.traffic_priority && n.audio_priority,
    }
}
