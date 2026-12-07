use anyhow::Result;
use crossbeam_channel::{Receiver, Sender, bounded};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Request, Response, StatusCode,
    body::{Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    convert::Infallible,
    net::{IpAddr, Ipv4Addr},
    thread,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpListener,
    sync::oneshot,
    task::JoinSet,
    time::timeout,
};
use tokio_rustls::TlsAcceptor;

const CONNECTIONS: usize = 16;
const READ_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) type Reply = Response<Full<Bytes>>;
pub(super) struct Message {
    pub request: Request<Bytes>,
    pub reply: oneshot::Sender<Reply>,
    pub peer: IpAddr,
}

pub(crate) struct PanelListener {
    pub(super) address: std::net::SocketAddr,
    pub(super) requests: Receiver<Message>,
    stop: Option<oneshot::Sender<()>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl PanelListener {
    pub(crate) fn bind(ip: Ipv4Addr, port: u16, tls: Option<TlsAcceptor>) -> Result<Self> {
        Self::from_socket(std::net::TcpListener::bind((ip, port))?, tls, None)
    }
    pub(super) fn bind_remote(
        ip: Ipv4Addr,
        port: u16,
        tls: TlsAcceptor,
        vpn: Option<Ipv4Addr>,
    ) -> Result<Self> {
        Self::from_socket(std::net::TcpListener::bind((ip, port))?, Some(tls), vpn)
    }
    pub(super) fn from_socket(
        socket: std::net::TcpListener,
        tls: Option<TlsAcceptor>,
        vpn: Option<Ipv4Addr>,
    ) -> Result<Self> {
        let address = socket.local_addr()?;
        let local = address.ip();
        socket.set_nonblocking(true)?;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let listener = {
            let _enter = rt.enter();
            TcpListener::from_std(socket)?
        };
        let (tx, requests) = bounded(CONNECTIONS);
        let (stop, mut stopped) = oneshot::channel();
        let worker = thread::Builder::new().name("panel-http".into()).spawn(move || {
            rt.block_on(async move {
                let mut tasks = JoinSet::new();
                loop {
                    tokio::select! {
                        biased;
                        _ = &mut stopped => break,
                        _ = tasks.join_next(), if !tasks.is_empty() => (),
                        accepted = listener.accept() => {
                            let (socket, peer) = match accepted {
                                Ok(pair) => pair,
                                Err(_) => {
                                    tokio::time::sleep(Duration::from_millis(50)).await;
                                    continue;
                                }
                            };
                            if tasks.len() >= CONNECTIONS { continue; }
                            let tx = tx.clone();
                            if let Some(tls) = tls.clone() {
                                if !matches!(peer.ip(), IpAddr::V4(ip) if rustyshine_protocol::net::private_ipv4_peer(ip, Some(local), vpn)) {
                                    continue;
                                }
                                tasks.spawn(async move {
                                    if let Ok(Ok(stream)) = timeout(READ_TIMEOUT, tls.accept(socket)).await {
                                        serve(stream, peer.ip(), tx).await;
                                    }
                                });
                            } else {
                                let ip = peer.ip();
                                tasks.spawn(serve(socket, ip, tx));
                            }
                        }
                    }
                }
                tasks.shutdown().await;
            });
        })?;
        Ok(Self {
            address,
            requests,
            stop: Some(stop),
            worker: Some(worker),
        })
    }
}
impl Drop for PanelListener {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

async fn serve(io: impl AsyncRead + AsyncWrite + Unpin, peer: IpAddr, tx: Sender<Message>) {
    let http = service_fn(|request: Request<Incoming>| {
        let tx = tx.clone();
        async move {
            let (parts, body) = request.into_parts();
            let response = match timeout(READ_TIMEOUT, Limited::new(body, 65536).collect()).await {
                Ok(Ok(body)) => {
                    let (reply, received) = oneshot::channel();
                    let request = Request::from_parts(parts, body.to_bytes());
                    if tx
                        .try_send(Message {
                            request,
                            reply,
                            peer,
                        })
                        .is_ok()
                        && let Ok(response) = received.await
                    {
                        return Ok::<_, Infallible>(response);
                    }
                    StatusCode::SERVICE_UNAVAILABLE
                }
                Ok(Err(_)) => StatusCode::PAYLOAD_TOO_LARGE,
                Err(_) => StatusCode::REQUEST_TIMEOUT,
            };
            Ok(Response::builder()
                .status(response)
                .body(Full::default())
                .unwrap())
        }
    });
    // One request per connection. The outer deadline also bounds a stalled response writer.
    let mut builder = http1::Builder::new();
    builder
        .keep_alive(false)
        .max_buf_size(32768)
        .timer(TokioTimer::new())
        .header_read_timeout(READ_TIMEOUT);
    let _ = timeout(
        Duration::from_secs(60),
        builder.serve_connection(TokioIo::new(io), http),
    )
    .await;
}
