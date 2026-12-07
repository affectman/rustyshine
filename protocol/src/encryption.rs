//! Moonlight RTSP and video envelopes. Each channel and direction has a distinct nonce domain.
use anyhow::{Result, anyhow, ensure};
use ring::aead::{self, Aad, LessSafeKey, Nonce, Tag, UnboundKey};
use std::io::{Read, Write};

fn cipher(key: &[u8; 16]) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&aead::AES_128_GCM, key).expect("AES-128 key length"))
}
fn rtsp_nonce(sequence: u32, domain: &[u8; 2]) -> Nonce {
    let mut bytes = [0; 12];
    bytes[..4].copy_from_slice(&sequence.to_le_bytes());
    bytes[10..].copy_from_slice(domain);
    Nonce::assume_unique_for_key(bytes)
}
pub fn read_request(stream: &mut impl Read, key: &[u8; 16]) -> Result<(u32, Vec<u8>)> {
    let mut header = [0; 24];
    stream.read_exact(&mut header)?;
    let length = u32::from_be_bytes(header[..4].try_into()?);
    ensure!(length & 0x80000000 != 0, "Encrypted RTSP required");
    let length = (length & 0x7fffffff) as usize;
    ensure!(
        (1..=65536).contains(&length),
        "Invalid encrypted RTSP length"
    );
    let sequence = u32::from_be_bytes(header[4..8].try_into()?);
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes)?;
    let tag: [u8; 16] = header[8..].try_into()?;
    cipher(key)
        .open_in_place_separate_tag(
            rtsp_nonce(sequence, b"CR"),
            Aad::empty(),
            Tag::from(tag),
            &mut bytes,
            0..,
        )
        .map_err(|_| anyhow!("RTSP authentication failed"))?;
    Ok((sequence, bytes))
}
pub fn write_reply(
    stream: &mut impl Write,
    key: &[u8; 16],
    sequence: u32,
    mut reply: Vec<u8>,
) -> Result<()> {
    let tag = cipher(key)
        .seal_in_place_separate_tag(rtsp_nonce(sequence, b"HR"), Aad::empty(), &mut reply)
        .map_err(|_| anyhow!("RTSP encryption failed"))?;
    stream.write_all(&(0x80000000 | u32::try_from(reply.len())?).to_be_bytes())?;
    stream.write_all(&sequence.to_be_bytes())?;
    stream.write_all(tag.as_ref())?;
    stream.write_all(&reply)?;
    Ok(())
}
pub struct VideoCipher {
    cipher: LessSafeKey,
    sequence: u64,
    scratch: Vec<u8>,
}
impl VideoCipher {
    pub fn new(key: &[u8; 16]) -> Self {
        Self {
            cipher: cipher(key),
            sequence: 0,
            scratch: Vec::with_capacity(1600),
        }
    }
    pub fn packet(&mut self, packet: &[u8]) -> Result<&[u8]> {
        let mut nonce = [0; 12];
        nonce[..8].copy_from_slice(&self.sequence.to_le_bytes());
        nonce[11] = b'V';
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| anyhow!("Video nonce exhausted"))?;
        self.scratch.clear();
        self.scratch.extend_from_slice(&nonce);
        self.scratch.extend_from_slice(&packet[20..24]);
        self.scratch.resize(32, 0);
        self.scratch.extend_from_slice(packet);
        let tag = self
            .cipher
            .seal_in_place_separate_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::empty(),
                &mut self.scratch[32..],
            )
            .map_err(|_| anyhow!("Video encryption failed"))?;
        self.scratch[16..32].copy_from_slice(tag.as_ref());
        Ok(&self.scratch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const KEY: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
    // OpenSSL AES-GCM vectors for Moonlight's client RTSP, host RTSP and video envelopes.
    #[test]
    fn authenticated_rtsp_matches_independent_vectors() -> Result<()> {
        let mut raw = hex::decode(
            "8000001f00000001d06be718b3794e03ca783f2d7693c55c9fe452003a42126671bd82a9c5dbf662a0b4e6d63cc95d20911c8c0cabb2bf",
        )?;
        let (seq, request) = read_request(&mut raw.as_slice(), &KEY)?;
        assert_eq!(seq, 1);
        assert_eq!(request, b"OPTIONS * RTSP/1.0\r\nCSeq: 1\r\n\r\n");
        let mut reply = Vec::new();
        write_reply(
            &mut reply,
            &KEY,
            seq,
            b"RTSP/1.0 200 OK\r\nCSeq: 1\r\n\r\n".to_vec(),
        )?;
        assert_eq!(
            hex::encode(reply),
            "8000001c00000001f1734c68fca6356daf5717bc54c6f6a2600872b43a271f6b4fc685cedf9a7cb84351077c0cc521456e1d06e9"
        );
        raw[8] ^= 1;
        assert!(read_request(&mut raw.as_slice(), &KEY).is_err());
        assert!(read_request(&mut request.as_slice(), &KEY).is_err());
        Ok(())
    }
    #[test]
    fn video_encrypts_the_complete_fec_packet() -> Result<()> {
        let packet: Vec<u8> = (0..32).collect();
        let mut cipher = VideoCipher::new(&KEY);
        assert_eq!(
            hex::encode(cipher.packet(&packet)?),
            "00000000000000000000005614151617a32965a3f5a8f2fde98f66ea8891cafadf32752ed28e30bcf470238d5a28e257098dabe9b7fe55f17ec5c21419ac7342"
        );
        assert_eq!(cipher.packet(&packet)?[0], 1);
        Ok(())
    }
}
