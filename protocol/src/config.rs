//! What the host tells the protocol server at start.
use std::path::PathBuf;
#[derive(Clone)]
pub struct ApplicationConfig {
    pub title: String,
}
impl ApplicationConfig {
    pub fn id(&self) -> i32 {
        let bytes = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, self.title.as_bytes());
        (i32::from_le_bytes(bytes.as_ref()[..4].try_into().unwrap()) & i32::MAX).max(1)
    }
}
pub struct Config<A = std::net::Ipv4Addr> {
    pub name: String,
    pub address: A,
    pub base: u16,
    pub dir: PathBuf,
    pub applications: Vec<ApplicationConfig>,
}
