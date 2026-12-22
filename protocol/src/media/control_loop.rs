use super::{ExtensionPipes, MediaGate, Options, transient_udp};
use crate::{
    control::{Decoder, Message},
    enet::{Peer, Reception},
    extensions::{self as ext, Assembler, BitrateController, Chunker},
    input::{KeyRepeat, PointerRefresh},
    seam::{
        ClientMessage, EncoderControl, GamepadFeedback, GamepadFeedbackSink, HdrMetadata,
        InputEvent, ReceivedInput,
    },
};
use anyhow::{Result, ensure};
use crossbeam_channel::Sender;
use std::{
    collections::{BTreeMap, VecDeque},
    net::{SocketAddr, UdpSocket},
    ops::ControlFlow,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

/// How long an ENet DISCONNECT waits for authenticated traffic that would show it
/// was forged. Moonlight sends an authenticated health report every 100 ms.
const DISCONNECT_GRACE: Duration = Duration::from_millis(500);

#[allow(clippy::too_many_arguments)] // Channels of one session, owned by `start`.
pub(super) fn run_control(
    socket: UdpSocket,
    options: &Options,
    input: &Sender<ReceivedInput>,
    idr: &Sender<EncoderControl>,
    feedback: &GamepadFeedbackSink,
    extensions: &ExtensionPipes,
    gate: &MediaGate,
    stop: &AtomicBool,
) -> Result<()> {
    let wires = Wires {
        options,
        input,
        idr,
        feedback,
        extensions,
        gate,
    };
    let woken = match extensions.wake.bind(&socket) {
        Ok(()) => true,
        Err(error) => {
            tracing::debug!(
                "Gamepad feedback and host updates will wait for the next receive: {error}"
            );
            false
        }
    };
    let mut control = ControlLoop::new(socket, wires, woken);
    let outcome = loop {
        if let ControlFlow::Break(outcome) = control.pass(stop)? {
            break outcome;
        }
    };
    stop.store(true, Ordering::Release);
    control.finish()?;
    outcome
}

/// Whether the control loop looks every 5 ms instead of every 25 ms for what is due
/// between two datagrams of the client.
fn fast_poll(gamepads: bool, key_held: bool, woken: bool) -> bool {
    key_held || (gamepads && !woken)
}

/// The channels of one session, owned by `start`.
#[derive(Clone, Copy)]
struct Wires<'a> {
    options: &'a Options,
    input: &'a Sender<ReceivedInput>,
    idr: &'a Sender<EncoderControl>,
    feedback: &'a GamepadFeedbackSink,
    extensions: &'a ExtensionPipes,
    gate: &'a MediaGate,
}

/// How one pass of the control loop went. `Break` ends the stream with its outcome,
/// and the client is still told. An error beside it is a socket or a cipher that
/// failed: nothing more can be sent.
type Pass = Result<ControlFlow<Result<()>>>;

fn next() -> Pass {
    Ok(ControlFlow::Continue(()))
}

fn end(outcome: Result<()>) -> Pass {
    Ok(ControlFlow::Break(outcome))
}

/// The control stream of one session: ENet over UDP with encrypted GameStream control
/// messages inside.
struct ControlLoop<'a> {
    socket: UdpSocket,
    wires: Wires<'a>,
    connection: Option<(SocketAddr, Peer)>,
    state: ControlState,
    buffer: [u8; 4096],
    fast_poll: bool,
    /// What the host queues for the client wakes the receive wait, so nothing but the
    /// repeat of a held key has to be looked for between datagrams.
    woken: bool,
    /// When an ENet DISCONNECT arrived that authenticated traffic has not disproved.
    disconnect_at: Option<Instant>,
    /// The client is gone: there is nobody to tell that the stream ended.
    peer_left: bool,
}

/// What the control stream remembers between datagrams. It is apart from the ENet
/// peer, which calls back into it while it reads a datagram.
struct ControlState {
    decoder: Decoder,
    last_auth: Instant,
    adaptive: AdaptiveBitrate,
    clipboard: Assembler,
    chunker: Chunker,
    /// Pointer shapes the client already has.
    cursor_shapes: SentShapes,
    /// Extension messages wait here until the ENet window has room.
    outgoing: ExtensionQueue,
    /// Moonlight can send both an arrival and the initial held state before capture opens.
    arrivals: BTreeMap<u16, EarlyGamepad>,
    active_pads: u16,
    effects: RunningEffects,
    queued_hdr: Option<HdrMetadata>,
    pointer_refresh: PointerRefresh,
    key_repeat: KeyRepeat,
    /// The input consumer did not take an event. Losing a key-up leaves a held key.
    input_stalled: bool,
}

/// The effects the client's controllers keep up on their own, each as the event that
/// ends it.
#[derive(Default)]
struct RunningEffects(Vec<GamepadFeedback>);

impl RunningEffects {
    fn sent(&mut self, effect: GamepadFeedback) {
        let Some(stop) = effect.stop() else { return };
        self.0.retain(|other| *other != stop);
        if effect != stop {
            self.0.push(stop);
        }
    }
}

impl<'a> ControlLoop<'a> {
    fn new(socket: UdpSocket, wires: Wires<'a>, woken: bool) -> Self {
        Self {
            socket,
            wires,
            connection: None,
            state: ControlState {
                decoder: Decoder::new(&wires.options.key),
                last_auth: Instant::now(),
                adaptive: AdaptiveBitrate::default(),
                clipboard: Assembler::new(ext::CLIPBOARD_LIMIT),
                chunker: Chunker::default(),
                cursor_shapes: SentShapes::default(),
                outgoing: ExtensionQueue::default(),
                arrivals: BTreeMap::new(),
                active_pads: 0,
                effects: RunningEffects::default(),
                queued_hdr: None,
                pointer_refresh: PointerRefresh::default(),
                key_repeat: KeyRepeat::default(),
                input_stalled: false,
            },
            buffer: [0u8; 4096],
            fast_poll: false,
            woken,
            disconnect_at: None,
            peer_left: false,
        }
    }

    /// Check that the stream is alive, send what is due and wait for one datagram.
    fn pass(&mut self, stop: &AtomicBool) -> Pass {
        let wires = self.wires;
        if stop.load(Ordering::Acquire) {
            return end(Ok(()));
        }
        if self
            .disconnect_at
            .is_some_and(|at| at.elapsed() >= DISCONNECT_GRACE)
        {
            self.peer_left = true;
            return end(Ok(()));
        }
        // The repeats of a held key are due between datagrams. So is a gamepad's
        // feedback when nothing wakes this wait for it: with a controller connected the
        // loop otherwise woke 200 times a second for the whole session.
        let fast_poll = fast_poll(
            self.state.active_pads != 0,
            self.state.key_repeat.active(),
            self.woken,
        );
        if self.fast_poll != fast_poll {
            self.fast_poll = fast_poll;
            self.socket
                .set_read_timeout(Some(Duration::from_millis(if self.fast_poll {
                    5
                } else {
                    25
                })))?;
        }
        // Moonlight sends authenticated control health reports every 100 ms.
        // Allow extra time for the initial display/encoder setup, then release
        // held input promptly when a client disappears without a disconnect.
        let timeout = if wires.gate.authenticated.load(Ordering::Acquire) {
            3
        } else {
            15
        };
        if self.state.last_auth.elapsed() >= Duration::from_secs(timeout) {
            return end(Err(anyhow::anyhow!("control activity timed out")));
        }
        if let ControlFlow::Break(outcome) = self.send_pending()? {
            return end(outcome);
        }
        self.receive()
    }

    /// Send what is due to the client: the handshake reply, HDR metadata and, once the
    /// stream is open, gamepad feedback and extension messages.
    fn send_pending(&mut self) -> Pass {
        let Some((remote, peer)) = self.connection.as_mut() else {
            return next();
        };
        let (wires, state, socket) = (self.wires, &mut self.state, &self.socket);
        let gate = wires.gate;
        if let Some(reply) = peer.handshake()
            && let Err(error) = socket.send_to(&reply, *remote)
            && !transient_udp(&error)
        {
            return Err(error.into());
        }
        if gate.capture_authenticated()
            && wires.options.hdr
            && peer.can_send()
            && let Some(metadata) = gate.capture_ready.hdr()
            && state.queued_hdr != Some(metadata)
        {
            peer.queue(&state.decoder.hdr_mode(metadata)?);
            state.queued_hdr = Some(metadata);
        }
        if gate.open()
            && let ControlFlow::Break(outcome) = state.queue_for_client(&wires, peer)?
        {
            return end(outcome);
        }
        if gate.capture_authenticated() {
            match peer.flush(|wire| socket.send_to(wire, *remote).map(|_| ())) {
                Ok(()) if state.queued_hdr.is_some() && !peer.has_pending() => {
                    gate.hdr_pending.store(false, Ordering::Release)
                }
                Ok(()) => {}
                Err(error) if transient_udp(&error) => {}
                Err(error) => return Err(error.into()),
            }
        }
        next()
    }

    /// Wait for a datagram of the client and hand its messages to the session.
    fn receive(&mut self) -> Pass {
        let wires = self.wires;
        let (n, remote) = match self.socket.recv_from(&mut self.buffer) {
            Ok(packet) => packet,
            // An ICMP error is reported once per datagram, so retrying cannot spin.
            // Sleeping here would delay every input event queued behind it.
            Err(error) if transient_udp(&error) => return next(),
            Err(error) => return Err(error.into()),
        };
        if remote.ip() != wires.options.peer {
            return next();
        }
        let packet = &self.buffer[..n];
        if self.connection.is_none() {
            // The connect data from the SETUP reply ties this ENet peer to the session,
            // so a forged CONNECT from the client's address cannot take the slot.
            if let Ok(peer) = Peer::connect(packet)
                && (!wires.options.session_id || peer.connect_data() == wires.options.connect_data)
            {
                self.connection = Some((remote, peer));
            }
            return next();
        }
        let Some((address, peer)) = self.connection.as_mut() else {
            return next();
        };
        if *address != remote {
            return next();
        }
        let (state, socket) = (&mut self.state, &self.socket);
        let live = peer.accept(
            packet,
            |ack| {
                let _ = socket.send_to(ack, remote);
            },
            |payload| state.on_payload(&wires, payload),
        );
        if state.input_stalled {
            return end(Err(anyhow::anyhow!("input consumer stalled")));
        }
        if live == Reception::Overloaded {
            self.peer_left = true;
            return end(Err(anyhow::anyhow!("ENet receive buffer exhausted")));
        }
        if live == Reception::Disconnect && wires.gate.authenticated.load(Ordering::Acquire) {
            self.disconnect_at.get_or_insert_with(Instant::now);
        }
        // ENet DISCONNECT is not authenticated. End the session only when no
        // authenticated control traffic follows it; Moonlight reports every 100 ms.
        if self
            .disconnect_at
            .is_some_and(|at| self.state.last_auth > at)
        {
            self.disconnect_at = None;
        }
        next()
    }

    /// Tell a client that is still there that the stream is over: stop what its
    /// controllers still do, say when another device took the session, and terminate.
    fn finish(self) -> Result<()> {
        let Self {
            socket,
            wires,
            connection,
            state,
            peer_left,
            ..
        } = self;
        let mut decoder = state.decoder;
        if !peer_left
            && wires.gate.authenticated.load(Ordering::Acquire)
            && let Some((remote, mut peer)) = connection
        {
            for stop in state.effects.0 {
                peer.queue(&decoder.feedback(stop)?);
            }
            if wires.options.moved.load(Ordering::Acquire)
                && wires.options.extensions & ext::SESSION_TAKEOVER != 0
            {
                peer.queue(&decoder.extension(ext::SESSION_MOVED, &[])?);
            }
            peer.finish(&socket, remote, &decoder.termination()?)?;
        }
        Ok(())
    }
}

impl ControlState {
    /// The stream is open: queue what waits for the client while the ENet window has
    /// room.
    fn queue_for_client(&mut self, wires: &Wires, peer: &mut Peer) -> Pass {
        let Wires {
            options,
            input,
            idr,
            feedback,
            extensions,
            gate,
        } = *wires;
        let epoch = options.input_epoch.load(Ordering::Acquire);
        if let Err(error) = flush_arrivals(&mut self.arrivals, input, epoch) {
            return end(Err(error));
        }
        if options.native_pointers && self.pointer_refresh.take_due(epoch, Instant::now()) {
            // A later update can refresh a stationary pointer. Never let the refresh
            // displace a reliable transition or stop an otherwise healthy stream.
            let _ = input.try_send(ReceivedInput::received(
                InputEvent::RefreshPointers,
                options.generation,
                epoch,
                input.len(),
            ));
        }
        if options.key_repeat
            && let Some(keycode) = self
                .key_repeat
                .take_due(epoch, self.last_auth, Instant::now())
        {
            // A repeat that finds the queue full is skipped: the next one does as well.
            let _ = input.try_send(ReceivedInput::received(
                InputEvent::KeyDown { keycode },
                options.generation,
                epoch,
                input.len(),
            ));
        }
        while peer.can_send() {
            let Some(effect) = feedback.pop() else { break };
            self.effects.sent(effect);
            peer.queue(&self.decoder.feedback(effect)?);
        }
        if options.extensions != 0 {
            self.adaptive.sync(
                gate.capture_ready.applied_bitrate(),
                idr,
                &mut self.outgoing,
                Instant::now(),
            );
            queue_host_messages(
                options,
                extensions,
                &mut self.chunker,
                &mut self.cursor_shapes,
                &mut self.outgoing,
            );
            while peer.can_send() {
                let Some((kind, data)) = self.outgoing.messages.pop_front() else {
                    break;
                };
                peer.queue(&self.decoder.extension(kind, &data)?);
            }
        }
        next()
    }

    /// One payload of the control stream. Only a message that decrypts counts as the
    /// client's.
    fn on_payload(&mut self, wires: &Wires, payload: &[u8]) {
        let Some(message) = self.decoder.read(payload) else {
            return;
        };
        self.last_auth = Instant::now();
        match &message {
            Message::Input(InputEvent::GamepadArrival { index, .. }) => {
                self.active_pads |= 1u16 << index
            }
            Message::Input(InputEvent::GamepadUpdate(state)) => {
                self.active_pads |= 1u16 << state.index
            }
            Message::Input(InputEvent::GamepadDisconnected { index }) => {
                self.active_pads &= !(1u16 << index)
            }
            _ => {}
        }
        let Wires { gate, idr, .. } = *wires;
        match message {
            Message::Start => {
                gate.authenticated.store(true, Ordering::Release);
                request_keyframe(gate, idr);
            }
            Message::Idr => {
                request_keyframe(gate, idr);
            }
            Message::InvalidateReferences { first, last } => {
                let control = reference_recovery(gate, first, last);
                if control == EncoderControl::Idr || idr.try_send(control).is_err() {
                    request_keyframe(gate, idr);
                }
            }
            Message::Extension(kind, payload) => client_extension(
                wires.options,
                wires.extensions,
                &mut self.adaptive,
                &mut self.clipboard,
                kind,
                &payload,
            ),
            Message::Input(event) => self.on_input(wires, event),
            _ => {}
        }
    }

    /// Input goes to the platform once the stream is open. Before that only the
    /// gamepads are remembered, to be announced when it opens.
    fn on_input(&mut self, wires: &Wires, event: InputEvent) {
        let Wires {
            options,
            input,
            gate,
            ..
        } = *wires;
        let ready = gate.open();
        let epoch = options.input_epoch.load(Ordering::Acquire);
        if matches!(event, InputEvent::Pen { .. } | InputEvent::Touch { .. }) {
            if !options.native_pointers || !ready {
                return;
            }
            self.pointer_refresh.observe(&event, epoch, Instant::now());
        }
        let received = ReceivedInput::received(event, options.generation, epoch, input.len());
        if ready {
            if options.key_repeat {
                self.key_repeat
                    .observe(&received.event, epoch, Instant::now());
            }
            // Losing a key-up leaves a held key. Stop on congestion.
            self.input_stalled |= flush_arrivals(&mut self.arrivals, input, epoch).is_err()
                || input.try_send(received).is_err();
        } else {
            match &received.event {
                InputEvent::GamepadArrival { index, .. } => {
                    let pad = self.arrivals.entry(*index).or_default();
                    pad.arrival = Some(received);
                }
                InputEvent::GamepadUpdate(state) => {
                    let pad = self.arrivals.entry(state.index).or_default();
                    pad.state = Some(received);
                }
                // Clients report the battery once and then on change only.
                InputEvent::GamepadBattery { index, .. } => {
                    let pad = self.arrivals.entry(*index).or_default();
                    pad.battery = Some(received);
                }
                InputEvent::GamepadDisconnected { index } => {
                    self.arrivals.remove(index);
                }
                _ => {}
            }
        }
    }
}

pub(super) fn reference_recovery(gate: &MediaGate, first: u32, last: u32) -> EncoderControl {
    #[cfg(all(windows, feature = "nvenc-rfi"))]
    if let Some(stamp) = gate
        .reference_history
        .as_ref()
        .and_then(|history| history.lock().unwrap().resolve(first, last))
    {
        return EncoderControl::InvalidateReferences(stamp);
    }
    let _ = (gate, first, last);
    EncoderControl::Idr
}

pub(super) fn request_keyframe(gate: &MediaGate, recovery: &Sender<EncoderControl>) {
    // A blocked consumer must see the IDR even if other controls fill the
    // channel. Publish the flag before trying to wake a sleeping consumer.
    gate.capture_ready.request_keyframe();
    #[cfg(all(windows, feature = "nvenc-rfi"))]
    if gate.reference_history.is_some() {
        return;
    }
    let _ = recovery.try_send(EncoderControl::Idr);
}

// One clipboard transfer, the latest displays and bitrate, and up to one
// producer queue of latency samples can wait behind ENet's reliable window.
const MAX_PROBE_ACKS: usize = 32;

#[derive(Default)]
struct ExtensionQueue {
    messages: VecDeque<(u16, Vec<u8>)>,
}

impl ExtensionQueue {
    fn replace(&mut self, kind: u16, parts: impl IntoIterator<Item = Vec<u8>>) {
        self.messages.retain(|(queued, _)| *queued != kind);
        self.messages
            .extend(parts.into_iter().map(|data| (kind, data)));
    }

    /// Whether any part of a message of this kind still waits for the ENet window.
    fn holds(&self, kind: u16) -> bool {
        self.messages.iter().any(|(queued, _)| *queued == kind)
    }

    fn probe(&mut self, ack: Vec<u8>) {
        let mut probes = self
            .messages
            .iter()
            .enumerate()
            .filter(|(_, (kind, _))| *kind == ext::PROBE_ACK);
        if let Some((oldest, _)) = probes.next()
            && probes.count() >= MAX_PROBE_ACKS - 1
        {
            self.messages.remove(oldest);
        }
        self.messages.push_back((ext::PROBE_ACK, ack));
    }
}

#[derive(Default)]
struct AdaptiveBitrate {
    controller: Option<BitrateController>,
    target: Option<u32>,
    notified: Option<u32>,
    retry_at: Option<Instant>,
}

impl AdaptiveBitrate {
    fn request(&mut self, kbps: u32) {
        if self.target != Some(kbps) {
            self.target = Some(kbps);
            self.retry_at = None;
        }
    }

    fn sync(
        &mut self,
        applied: Option<u32>,
        encoder: &Sender<EncoderControl>,
        outgoing: &mut ExtensionQueue,
        now: Instant,
    ) {
        let Some(kbps) = self.target else { return };
        if let Some(applied) = applied
            && self.notified != Some(applied)
        {
            outgoing.replace(ext::BITRATE_CHANGED, [applied.to_le_bytes().to_vec()]);
            self.notified = Some(applied);
        }
        if applied == Some(kbps) {
            self.retry_at = None;
        } else if self.retry_at.is_none_or(|at| now >= at)
            // Fresh targets can share the queue with recovery. Retrying an
            // unconfirmed target must not fill it with the same command.
            && (self.retry_at.is_none() || encoder.is_empty())
            && encoder.try_send(EncoderControl::Bitrate { kbps }).is_ok()
        {
            // The capture worker may be paused, recovering, or unable to retarget.
            // A new target supersedes this one immediately, including while full.
            self.retry_at = Some(now + Duration::from_secs(1));
        }
    }
}

/// Pointer shapes sent in this session, most recent last. The client keeps more of them
/// than this, so a shape listed here is one it still has.
#[derive(Default)]
struct SentShapes {
    sent: VecDeque<u32>,
    /// The shape whose image went into the queue last. While a part of it still waits
    /// there, the client does not have it yet.
    queued: Option<u32>,
}

impl SentShapes {
    const KEPT: usize = 32;

    /// Whether the client has this shape. A known one becomes the most recent, as it does
    /// in the client's cache.
    fn known(&mut self, id: u32) -> bool {
        let Some(index) = self.sent.iter().position(|&sent| sent == id) else {
            return false;
        };
        self.sent.remove(index);
        self.sent.push_back(id);
        true
    }

    fn sent(&mut self, id: u32) {
        if self.sent.len() >= Self::KEPT {
            self.sent.pop_front();
        }
        self.sent.push_back(id);
    }

    fn forget(&mut self, id: u32) {
        self.sent.retain(|&sent| sent != id);
    }
}

/// A new shape goes before the state that names it; a shape the client has is not sent
/// again. A newer state replaces one still waiting.
///
/// The queue holds at most one image, of the latest new shape: a stalled ENet window must
/// not collect every shape the pointer takes. The image it replaces may have left in part;
/// the client drops a transfer that a new one interrupts. That shape is forgotten, and its
/// image goes again when the pointer takes it again: the capture sends the image with every
/// change of shape (`CursorUpdate`).
fn queue_cursor(
    update: ext::CursorUpdate,
    chunker: &mut Chunker,
    shapes: &mut SentShapes,
    outgoing: &mut ExtensionQueue,
) {
    if !shapes.known(update.shape)
        && let Some(image) = update.image.as_ref().filter(|i| i.id == update.shape)
    {
        if outgoing.holds(ext::CURSOR_SHAPE)
            && let Some(unsent) = shapes.queued
        {
            shapes.forget(unsent);
        }
        outgoing.replace(ext::CURSOR_SHAPE, chunker.split(&image.encode()));
        shapes.sent(image.id);
        shapes.queued = Some(image.id);
    }
    outgoing.replace(ext::CURSOR_STATE, [update.encode_state()]);
}

/// Host messages become control payloads; clipboard text is split into chunks.
fn queue_host_messages(
    options: &Options,
    extensions: &ExtensionPipes,
    chunker: &mut Chunker,
    cursor_shapes: &mut SentShapes,
    outgoing: &mut ExtensionQueue,
) {
    let updates = extensions.to_client.take();
    if options.extensions & ext::CLIPBOARD != 0
        && let Some(text) = updates.clipboard
    {
        outgoing.replace(ext::CLIPBOARD_TEXT, chunker.split(text.as_bytes()));
    }
    if options.extensions & ext::DISPLAY_SELECT != 0
        && let Some(displays) = updates.displays
    {
        outgoing.replace(ext::DISPLAYS, [displays]);
    }
    if options.extensions & ext::CLIENT_CURSOR != 0
        && let Some(update) = updates.cursor
    {
        queue_cursor(update, chunker, cursor_shapes, outgoing);
    }
    for ack in extensions.probe_acks.try_iter().take(MAX_PROBE_ACKS) {
        outgoing.probe(ack.encode().to_vec());
    }
}

/// Handles one authenticated client extension message within the negotiated mask.
fn client_extension(
    options: &Options,
    extensions: &ExtensionPipes,
    adaptive: &mut AdaptiveBitrate,
    clipboard: &mut Assembler,
    kind: u16,
    payload: &[u8],
) {
    let needed = ext::required(kind);
    if needed == u32::MAX || options.extensions & needed == 0 {
        return;
    }
    match kind {
        ext::NETWORK_REPORT => {
            let Some(report) = ext::NetworkReport::parse(payload) else {
                return;
            };
            extensions
                .client
                .lock()
                .unwrap()
                .get_or_insert_default()
                .add(&report);
            let ceiling = extensions.bitrate_ceiling.load(Ordering::Acquire);
            if ceiling == 0 {
                return;
            }
            let control = adaptive.controller.get_or_insert_with(|| {
                BitrateController::new(ceiling, options.fec_percent.load(Ordering::Acquire))
            });
            let change = control.report(&report, Instant::now());
            if let Some(percent) = change.fec_percent {
                options.fec_percent.store(percent, Ordering::Release);
            }
            if let Some(kbps) = change.bitrate_kbps {
                tracing::info!(
                    kbps,
                    lost = report.lost,
                    expected = report.expected,
                    rtt_us = report.rtt_us,
                    reverted = change.reverted,
                    "Adaptive bitrate"
                );
                adaptive.request(kbps);
            }
        }
        ext::PROBE if payload.len() >= 4 => {
            let id = u32::from_le_bytes(payload[..4].try_into().unwrap());
            extensions
                .probes
                .lock()
                .unwrap()
                .received(id, Instant::now());
        }
        ext::CLIPBOARD_TEXT => {
            if let Some(bytes) = clipboard.push(payload)
                && let Ok(text) = String::from_utf8(bytes)
            {
                let _ = extensions
                    .from_client
                    .try_send(ClientMessage::Clipboard(text));
            }
        }
        _ => {
            if let Some(message) = ext::client_message(kind, payload) {
                let _ = extensions.from_client.try_send(message);
            }
        }
    }
}

#[derive(Default)]
struct EarlyGamepad {
    arrival: Option<ReceivedInput>,
    state: Option<ReceivedInput>,
    battery: Option<ReceivedInput>,
}

fn flush_arrivals(
    arrivals: &mut BTreeMap<u16, EarlyGamepad>,
    input: &Sender<ReceivedInput>,
    epoch: u64,
) -> Result<()> {
    if !arrivals.is_empty() {
        for (_, pad) in std::mem::take(arrivals) {
            for mut event in pad.arrival.into_iter().chain(pad.state).chain(pad.battery) {
                // The first arrival and held state describe the controller at session startup.
                event.desktop_epoch = epoch;
                ensure!(input.try_send(event).is_ok(), "input consumer stalled");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod queue_tests {
    use super::*;
    use crate::seam::TriggerSide;

    #[test]
    fn a_connected_gamepad_does_not_keep_the_loop_awake_when_feedback_wakes_it() {
        // Nothing due between datagrams.
        assert!(!fast_poll(false, false, true));
        // A held key repeats every 33 ms, whoever wakes the loop.
        assert!(fast_poll(false, true, true));
        // A controller: only without the wake does its feedback have to be looked for.
        assert!(!fast_poll(true, false, true));
        assert!(fast_poll(true, false, false));
    }

    #[test]
    fn stalled_window_keeps_one_clipboard_and_latest_control_state() {
        let mut queue = ExtensionQueue::default();
        let mut chunker = Chunker::default();
        let options = Options {
            extensions: ext::CLIPBOARD | ext::DISPLAY_SELECT | ext::LATENCY_PROBE,
            ..crate::media::tests::audio_options(false)
        };
        let (host, to_client) = ext::HostUpdates::channel(Default::default());
        let (probe_tx, probe_acks) = crossbeam_channel::bounded(1);
        let pipes = ExtensionPipes {
            to_client,
            probe_acks,
            ..ExtensionPipes::idle()
        };
        let display = |id| ext::DisplayInfo {
            id,
            ..Default::default()
        };
        for value in 0..64u8 {
            let text = String::from_utf8(vec![value; ext::CLIPBOARD_LIMIT]).unwrap();
            host.try_send(ext::HostMessage::Clipboard(text)).unwrap();
            host.try_send(ext::HostMessage::Displays(vec![display(value.into())]))
                .unwrap();
            probe_tx
                .try_send(ext::ProbeAck {
                    id: value.into(),
                    frame: 0,
                    input_to_capture_us: 0,
                    capture_to_send_us: 0,
                })
                .unwrap();
            queue.replace(ext::BITRATE_CHANGED, [vec![value]]);
            queue_host_messages(
                &options,
                &pipes,
                &mut chunker,
                &mut SentShapes::default(),
                &mut queue,
            );
        }
        assert_eq!(
            queue.messages.len(),
            ext::CLIPBOARD_LIMIT.div_ceil(ext::CHUNK) + MAX_PROBE_ACKS + 2
        );
        let mut clipboard = Assembler::new(ext::CLIPBOARD_LIMIT);
        let mut probes = vec![];
        let mut text = None;
        for (kind, bytes) in queue.messages {
            match kind {
                ext::CLIPBOARD_TEXT => {
                    assert!(text.is_none());
                    text = clipboard.push(&bytes);
                }
                ext::PROBE_ACK => probes.push(bytes[0]),
                ext::DISPLAYS => assert_eq!(bytes, ext::encode_displays(&[display(63)])),
                ext::BITRATE_CHANGED => assert_eq!(bytes, [63]),
                _ => panic!("unexpected extension {kind}"),
            }
        }
        assert_eq!(text.unwrap(), vec![63; ext::CLIPBOARD_LIMIT]);
        assert_eq!(probes, (32..64).collect::<Vec<_>>());
    }

    #[test]
    fn pointer_shapes_go_once_before_the_state_that_names_them() {
        let options = Options {
            extensions: ext::CLIENT_CURSOR,
            ..crate::media::tests::audio_options(false)
        };
        let (host, to_client) = ext::HostUpdates::channel(Default::default());
        let pipes = ExtensionPipes {
            to_client,
            ..ExtensionPipes::idle()
        };
        let (mut queue, mut chunker, mut shapes) = (
            ExtensionQueue::default(),
            Chunker::default(),
            SentShapes::default(),
        );
        let big = ext::CursorImage::new(64, 64, 1, 2, vec![7; 64 * 64 * 4]);
        let small = ext::CursorImage::new(1, 1, 0, 0, vec![1, 2, 3, 255]);
        let update = |image: &ext::CursorImage, visible, with_image: bool| {
            ext::HostMessage::Cursor(ext::CursorUpdate {
                visible,
                available: true,
                shape: image.id,
                image: with_image.then(|| image.clone()),
            })
        };
        let mut send = |message, queue: &mut ExtensionQueue| {
            host.try_send(message).unwrap();
            queue_host_messages(&options, &pipes, &mut chunker, &mut shapes, queue);
        };
        // Each step leaves through an open ENet window before the next one.
        let mut delivered = vec![];
        // The image waits with a later state that only names it.
        host.try_send(update(&big, true, true)).unwrap();
        send(update(&big, false, false), &mut queue);
        delivered.extend(queue.messages.drain(..));
        send(update(&small, true, true), &mut queue);
        delivered.extend(queue.messages.drain(..));
        // Back to a shape the client has: only the state.
        send(update(&big, true, true), &mut queue);
        delivered.extend(queue.messages.drain(..));
        let mut assembler = Assembler::new(ext::CursorImage::LIMIT);
        let mut shapes_seen = vec![];
        let mut states = vec![];
        for (kind, bytes) in delivered {
            match kind {
                ext::CURSOR_SHAPE => shapes_seen.extend(assembler.push(&bytes)),
                ext::CURSOR_STATE => {
                    let named = u32::from_le_bytes(bytes[1..5].try_into().unwrap());
                    assert!(
                        shapes_seen
                            .iter()
                            .any(|shape| shape[..4] == named.to_le_bytes()),
                        "the image arrives before the state that names it"
                    );
                    states.push(bytes);
                }
                _ => panic!("unexpected extension {kind}"),
            }
        }
        assert_eq!(shapes_seen, [big.encode(), small.encode()]);
        // Bit 0 visible, bit 1 available.
        let state = |flags: u8, image: &ext::CursorImage| {
            let mut state = vec![flags];
            state.extend(image.id.to_le_bytes());
            state
        };
        assert_eq!(
            states,
            [state(0b10, &big), state(0b11, &small), state(0b11, &big)]
        );
    }

    #[test]
    fn a_stalled_window_holds_only_the_latest_pointer_image() {
        let options = Options {
            extensions: ext::CLIENT_CURSOR,
            ..crate::media::tests::audio_options(false)
        };
        let (host, to_client) = ext::HostUpdates::channel(Default::default());
        let pipes = ExtensionPipes {
            to_client,
            ..ExtensionPipes::idle()
        };
        let (mut queue, mut chunker, mut shapes) = (
            ExtensionQueue::default(),
            Chunker::default(),
            SentShapes::default(),
        );
        let mut send = |image: &ext::CursorImage, queue: &mut ExtensionQueue| {
            host.try_send(ext::HostMessage::Cursor(ext::CursorUpdate {
                visible: true,
                available: true,
                shape: image.id,
                image: Some(image.clone()),
            }))
            .unwrap();
            queue_host_messages(&options, &pipes, &mut chunker, &mut shapes, queue);
        };
        let pointers: Vec<_> = (0..40u8)
            .map(|n| ext::CursorImage::new(64, 64, 0, 0, vec![n; 64 * 64 * 4]))
            .collect();
        // The window does not open while the pointer takes forty new shapes.
        for pointer in &pointers {
            send(pointer, &mut queue);
        }
        let parts = |queue: &ExtensionQueue, kind| {
            queue
                .messages
                .iter()
                .filter(|(queued, _)| *queued == kind)
                .count()
        };
        let last = &pointers[39];
        assert_eq!(
            parts(&queue, ext::CURSOR_SHAPE),
            last.encode().len().div_ceil(ext::CHUNK)
        );
        assert_eq!(parts(&queue, ext::CURSOR_STATE), 1);

        // Two parts of the last image leave, then the pointer goes back to the first shape.
        let mut delivered: Vec<_> = queue.messages.drain(..2).collect();
        send(&pointers[0], &mut queue);
        delivered.extend(queue.messages.drain(..));
        let mut assembler = Assembler::new(ext::CursorImage::LIMIT);
        let assembled: Vec<_> = delivered
            .iter()
            .filter(|(kind, _)| *kind == ext::CURSOR_SHAPE)
            .filter_map(|(_, bytes)| assembler.push(bytes))
            .collect();
        assert_eq!(
            assembled,
            [pointers[0].encode()],
            "the client drops the interrupted transfer and gets the first shape"
        );

        // The last shape never arrived whole, so it goes again.
        send(last, &mut queue);
        let resent: Vec<_> = queue
            .messages
            .iter()
            .filter(|(kind, _)| *kind == ext::CURSOR_SHAPE)
            .filter_map(|(_, bytes)| assembler.push(bytes))
            .collect();
        assert_eq!(resent, [last.encode()]);
    }

    #[test]
    fn delayed_encoder_gets_one_bitrate_and_leaves_room_for_recovery() {
        let mut adaptive = AdaptiveBitrate::default();
        let mut queue = ExtensionQueue::default();
        let (encoder, controls) = crossbeam_channel::bounded(4);
        let now = Instant::now();
        adaptive.request(15_000);
        for tick in 0..10 {
            adaptive.request(15_000);
            adaptive.sync(None, &encoder, &mut queue, now + Duration::from_secs(tick));
        }
        assert_eq!(controls.len(), 1);
        adaptive.request(12_000);
        adaptive.sync(None, &encoder, &mut queue, now + Duration::from_secs(11));
        assert_eq!(
            controls.try_recv().unwrap(),
            EncoderControl::Bitrate { kbps: 15_000 }
        );
        adaptive.sync(None, &encoder, &mut queue, now + Duration::from_secs(12));
        assert_eq!(
            controls.try_recv().unwrap(),
            EncoderControl::Bitrate { kbps: 12_000 }
        );
        assert!(controls.is_empty() && queue.messages.is_empty());
    }

    #[test]
    fn adaptive_target_survives_backpressure_and_requires_encoder_confirmation() {
        let mut adaptive = AdaptiveBitrate::default();
        let mut queue = ExtensionQueue::default();
        let (tx, rx) = crossbeam_channel::bounded(1);
        tx.send(EncoderControl::Idr).unwrap();
        let now = Instant::now();
        adaptive.request(15_000);
        adaptive.sync(None, &tx, &mut queue, now);
        adaptive.request(12_000);
        assert_eq!(rx.try_recv().unwrap(), EncoderControl::Idr);
        adaptive.sync(None, &tx, &mut queue, now);
        assert_eq!(
            rx.try_recv().unwrap(),
            EncoderControl::Bitrate { kbps: 12_000 }
        );
        adaptive.sync(None, &tx, &mut queue, now + Duration::from_secs(2));
        assert!(queue.messages.is_empty());
        assert_eq!(
            rx.try_recv().unwrap(),
            EncoderControl::Bitrate { kbps: 12_000 }
        );
        adaptive.sync(Some(12_000), &tx, &mut queue, now + Duration::from_secs(3));
        assert_eq!(
            queue.messages.pop_front(),
            Some((ext::BITRATE_CHANGED, 12_000u32.to_le_bytes().to_vec()))
        );
        adaptive.sync(Some(12_000), &tx, &mut queue, now + Duration::from_secs(4));
        assert!(queue.messages.is_empty() && rx.is_empty());
        adaptive.sync(None, &tx, &mut queue, now + Duration::from_secs(5));
        assert_eq!(
            rx.try_recv().unwrap(),
            EncoderControl::Bitrate { kbps: 12_000 }
        );
    }

    #[test]
    fn a_stream_ends_what_the_controllers_still_do_and_nothing_else() {
        let rumble = |index, low| GamepadFeedback::Rumble {
            index,
            low,
            high: 0,
        };
        let trigger = |side, effect| GamepadFeedback::AdaptiveTrigger {
            index: 1,
            side,
            effect,
        };
        let off = GamepadFeedback::TRIGGER_OFF;
        let mut effects = RunningEffects::default();
        for effect in [
            rumble(0, 700),
            rumble(1, 5),
            trigger(TriggerSide::Left, [0x21; 11]),
            trigger(TriggerSide::Right, [0x26; 11]),
            GamepadFeedback::Led {
                index: 1,
                red: 1,
                green: 2,
                blue: 3,
            },
            rumble(0, 900),
            trigger(TriggerSide::Left, off),
            rumble(1, 0),
        ] {
            effects.sent(effect);
        }
        assert_eq!(effects.0, [trigger(TriggerSide::Right, off), rumble(0, 0)]);
    }

    #[test]
    fn applied_bitrate_is_announced_when_a_new_target_is_unconfirmed() {
        let mut adaptive = AdaptiveBitrate::default();
        let mut queue = ExtensionQueue::default();
        let (encoder, controls) = crossbeam_channel::bounded(1);
        let now = Instant::now();
        adaptive.request(15_000);
        adaptive.sync(None, &encoder, &mut queue, now);
        assert_eq!(
            controls.try_recv().unwrap(),
            EncoderControl::Bitrate { kbps: 15_000 }
        );
        adaptive.request(12_000);
        adaptive.sync(Some(15_000), &encoder, &mut queue, now);
        assert_eq!(
            queue.messages.pop_front(),
            Some((ext::BITRATE_CHANGED, 15_000u32.to_le_bytes().to_vec()))
        );
        assert_eq!(
            controls.try_recv().unwrap(),
            EncoderControl::Bitrate { kbps: 12_000 }
        );
        for tick in 1..=3 {
            adaptive.sync(
                Some(15_000),
                &encoder,
                &mut queue,
                now + Duration::from_secs(tick),
            );
            assert_eq!(
                controls.try_recv().unwrap(),
                EncoderControl::Bitrate { kbps: 12_000 }
            );
            assert!(queue.messages.is_empty());
        }
    }
}
