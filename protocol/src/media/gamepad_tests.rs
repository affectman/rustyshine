use super::test_client::{acknowledge, connect, receive};
use super::*;
use crate::seam::{GamepadFeedback, InputEvent};
use std::net::Ipv4Addr;

// Independent AES-GCM vectors for launch key 0xc2 repeated 16 times.
const ARRIVAL: &str =
    "01002800000000001f521afb2eac84e055722b934dade8cc0282db7ada36db4216ecfd39d6eb15a70798434b";
const START: &str = "01001800010000007deaa063379c110cd8f0c30ca9b3cadc3d9eac24";
const INITIAL_STATE: &str = "01003a0002000000206b44cef1495c417fb9dedc2de5d4530b50d3bc410a9780fe33065f6a10910f1fa11cfa7c977ac4e0fe60b75c00bfc59677deb50dc8";
const NEXT_STATE: &str = "01003a00030000007f5e2987763dc9da423b8a6c9922520039cf2779b2ccb9fdac0da6ed6d718215dc56c1f9295275606f4dae971a0a2bcfbe1cc07890e8";
const MOTORS: &str = "01002200000000005234cebedca2cada1096c18ada063ce0417f282a8383dba8c00daad704f9";
const STOP_MOTORS: &str =
    "0100220001000000eef8fb6580a3a30f0c909fbe4922ab7624b69a145daba6411ad868fa274b";
const TERMINATION: &str = "01001c00020000005b700f5eda1ac92e565138b4965389bbbb2a1bffe0633d5b";

fn send_control(client: &UdpSocket, channel: u8, sequence: u16, cipher_hex: &str) -> Result<()> {
    test_client::send(client, channel, sequence, &hex::decode(cipher_hex)?)
}

/// The next reliable command after `acknowledged`. The host may send one more copy of
/// that command while its acknowledgement is still on the way: a loaded macOS runner once
/// delivered such a copy where the stop effect was expected. Copies are skipped.
fn receive_after(client: &UdpSocket, acknowledged: &[u8]) -> Result<Vec<u8>> {
    for _ in 0..8 {
        let packet = receive(client, 0x86)?;
        if packet[6..8] != acknowledged[6..8] {
            return Ok(packet);
        }
    }
    anyhow::bail!("the host kept repeating an acknowledged command")
}

#[test]
fn early_arrival_rumble_retry_stop_and_termination_share_one_stream() -> Result<()> {
    for ending in [
        Ending::StopEffect,
        Ending::CloseStream,
        Ending::InputFailure,
    ] {
        verify_session(ending)?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Ending {
    StopEffect,
    CloseStream,
    InputFailure,
}

fn verify_session(ending: Ending) -> Result<()> {
    let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    server.set_read_timeout(Some(Duration::from_millis(25)))?;
    let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    client.connect(server.local_addr()?)?;
    client.set_read_timeout(Some(Duration::from_secs(2)))?;
    let (tx, rx) = bounded(16);
    let (idr, _recovery) = bounded(1);
    let gate = MediaGate {
        authenticated: false.into(),
        capture_ready: Default::default(),
        hdr_pending: false.into(),
        #[cfg(all(windows, feature = "nvenc-rfi"))]
        reference_history: None,
    };
    let feedback = GamepadFeedbackSink::default();
    let stop = AtomicBool::new(false);
    thread::scope(|scope| -> Result<()> {
        let handle = scope.spawn(|| {
            run_control(
                server,
                &super::tests::audio_options(false),
                &tx,
                &idr,
                &feedback,
                &super::ExtensionPipes::idle(),
                &gate,
                &stop,
            )
        });
        connect(&client)?;
        send_control(&client, 0x12, 1, ARRIVAL)?;
        receive(&client, 1)?;
        send_control(&client, 0, 1, START)?;
        receive(&client, 1)?;
        send_control(&client, 0x12, 2, INITIAL_STATE)?;
        receive(&client, 1)?;
        assert!(rx.try_recv().is_err());
        gate.capture_ready.store(true, Ordering::Release);
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(1))?.event,
            InputEvent::GamepadArrival { index: 2, .. }
        ));
        assert!(
            matches!(rx.recv_timeout(Duration::from_secs(1))?.event, InputEvent::GamepadUpdate(state) if state.index == 2 && state.left_trigger == 51)
        );
        feedback.send(GamepadFeedback::Rumble {
            index: 2,
            low: 0x4141,
            high: 0x7272,
        });
        let first = receive(&client, 0x86)?;
        assert_eq!(&first[10..], hex::decode(MOTORS)?);
        // Discard the first packet. A retry must preserve both sequence and ciphertext.
        let retry = receive(&client, 0x86)?;
        assert_eq!(&retry[4..], &first[4..]);
        acknowledge(&client, &retry)?;
        match ending {
            Ending::StopEffect => feedback.send(GamepadFeedback::Rumble {
                index: 2,
                low: 0,
                high: 0,
            }),
            Ending::CloseStream => stop.store(true, Ordering::Release),
            Ending::InputFailure => {
                drop(rx);
                send_control(&client, 0x12, 3, NEXT_STATE)?;
            }
        }
        let end_effect = receive_after(&client, &retry)?;
        assert_eq!(&end_effect[6..8], &[0, 2]);
        assert_eq!(&end_effect[10..], hex::decode(STOP_MOTORS)?);
        acknowledge(&client, &end_effect)?;
        stop.store(true, Ordering::Release);
        let closed = receive_after(&client, &end_effect)?;
        assert_eq!(&closed[6..8], &[0, 3]);
        assert_eq!(&closed[10..], hex::decode(TERMINATION)?);
        acknowledge(&client, &closed)?;
        let result = handle.join().unwrap();
        if matches!(ending, Ending::InputFailure) {
            assert_eq!(result.unwrap_err().to_string(), "input consumer stalled");
            Ok(())
        } else {
            result
        }
    })
}
