use super::*;
use std::time::Instant;

pub(super) fn connect(client: &UdpSocket) -> Result<()> {
    let mut connect = [0u8; 52];
    connect[..12].copy_from_slice(&[0x8f, 0xff, 0, 0, 0x82, 255, 0, 1, 0, 0, 255, 255]);
    connect[12..16].copy_from_slice(&1400u32.to_be_bytes());
    connect[20..24].copy_from_slice(&48u32.to_be_bytes());
    // Moonlight sends X-SS-Connect-Data from the SETUP reply in the CONNECT data word.
    let data = super::tests::audio_options(false).connect_data;
    connect[48..52].copy_from_slice(&data.to_be_bytes());
    client.send(&connect)?;
    acknowledge(client, &receive(client, 0x83)?)
}

pub(super) fn send(client: &UdpSocket, channel: u8, sequence: u16, payload: &[u8]) -> Result<()> {
    let mut packet = vec![0x80, 0, 0, 1, 0x86, channel];
    packet.extend(sequence.to_be_bytes());
    packet.extend((payload.len() as u16).to_be_bytes());
    packet.extend(payload);
    client.send(&packet)?;
    Ok(())
}

pub(super) fn disconnect(client: &UdpSocket) -> Result<()> {
    client.send(&[0x80, 0, 0, 2, 0x84, 255, 0, 2, 0, 0, 0, 0])?;
    Ok(())
}

pub(super) fn receive(client: &UdpSocket, kind: u8) -> Result<Vec<u8>> {
    // As long as the socket waits for one datagram: a loaded CI runner answers late, and
    // two seconds were not always enough for it.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut buf = [0; 1024];
    while Instant::now() < deadline {
        let size = client.recv(&mut buf)?;
        let start = if buf[0] & 0x80 == 0 { 2 } else { 4 };
        if size > start && buf[start] == kind {
            return Ok(buf[..size].to_vec());
        }
    }
    anyhow::bail!("missing ENet command {kind:#x}")
}

pub(super) fn acknowledge(client: &UdpSocket, sent: &[u8]) -> Result<()> {
    let mut ack = vec![0, 0, 1, sent[5]];
    ack.extend(&sent[6..8]);
    ack.extend(&sent[6..8]);
    ack.extend(&sent[2..4]);
    client.send(&ack)?;
    Ok(())
}
