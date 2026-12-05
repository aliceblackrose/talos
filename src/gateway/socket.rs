use std::{
    future::Future,
    io,
    pin::{Pin, pin},
    task::{Context, Poll, ready},
    time::{Duration, Instant},
};

use async_io::Timer;
use async_native_tls::TlsStream;
use async_net::TcpStream;
use futures_util::{
    future::{Either, select},
    io::{AsyncRead, AsyncWrite},
};
use serde_json::Value;
use soketto::{
    Incoming,
    connection::{self, Receiver, Sender},
    handshake::{Client, client::ServerResponse},
};
use ureq::http::Uri;

use super::{Frame, GatewayCompression, GatewayError, Recovery, compression::Decoder};
use crate::API_VERSION;

mod proxy;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_UPGRADE_BYTES: usize = 16 * 1024;
pub(super) const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_SEND_BYTES: usize = 4096;

#[derive(Clone)]
pub(super) struct GatewayHost(String);

impl GatewayHost {
    pub(super) fn parse(url: &str) -> Result<Self, GatewayError> {
        let uri: Uri = url.parse().map_err(|_| GatewayError::InvalidUrl)?;
        let host = uri
            .host()
            .ok_or(GatewayError::InvalidUrl)?
            .to_ascii_lowercase();
        let is_gateway = host == "gateway.discord.gg"
            || host
                .strip_prefix("gateway-")
                .and_then(|host| host.strip_suffix(".discord.gg"))
                .is_some_and(|region| {
                    !region.is_empty()
                        && region
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                });
        if !is_gateway
            || uri.scheme_str() != Some("wss")
            || uri.authority().is_none_or(|authority| {
                authority.as_str().contains('@')
                    || (authority.as_str() != authority.host() && authority.port_u16() != Some(443))
            })
            || uri.path() != "/"
            || uri.query().is_some()
            || url.contains('#')
        {
            return Err(GatewayError::InvalidUrl);
        }
        Ok(Self(host))
    }
}

pub(super) struct Connection<T> {
    pub(super) sender: Sender<T>,
    pub(super) receiver: Receiver<T>,
}

impl Connection<UpgradeIo<TlsStream<TcpStream>>> {
    pub(super) async fn connect(
        host: &GatewayHost,
        compression: GatewayCompression,
    ) -> Result<Self, GatewayError> {
        before(Instant::now() + CONNECT_TIMEOUT, async {
            let stream = match proxy::from_environment(host)? {
                Some(proxy) => proxy::connect(host, &proxy).await?,
                None => TcpStream::connect((host.0.as_str(), 443))
                    .await
                    .map_err(|_| GatewayError::Transport)?,
            };
            let tls = async_native_tls::connect(host.0.as_str(), stream)
                .await
                .map_err(|_| GatewayError::Handshake)?;
            upgrade(tls, &host.0, compression).await
        })
        .await?
    }
}

pub(super) async fn upgrade<T: AsyncRead + AsyncWrite + Unpin>(
    stream: T,
    host: &str,
    compression: GatewayCompression,
) -> Result<Connection<UpgradeIo<T>>, GatewayError> {
    let mut io = UpgradeIo {
        stream,
        remaining: Some(MAX_UPGRADE_BYTES),
    };
    let resource = format!("/?v={API_VERSION}&encoding=json{}", compression.query());
    let mut client = Client::new(&mut io, host, &resource);
    match client.handshake().await {
        Ok(ServerResponse::Accepted { protocol: None }) => {}
        _ => return Err(GatewayError::Handshake),
    }
    let buffered = client.take_buffer();
    drop(client);
    io.remaining = None;
    let mut builder = connection::Builder::new(io, connection::Mode::Client);
    builder.set_buffer(buffered);
    builder.set_max_message_size(MAX_MESSAGE_BYTES);
    builder.set_max_frame_size(MAX_MESSAGE_BYTES);
    let (sender, receiver) = builder.finish();
    Ok(Connection { sender, receiver })
}

pub(super) async fn receive<S: AsyncRead + AsyncWrite + Unpin>(
    receiver: &mut Receiver<S>,
    decoder: &mut Decoder,
) -> Result<Frame, GatewayError> {
    loop {
        let buffer = decoder.buffer();
        let data = loop {
            match receiver.receive(buffer).await.map_err(socket_error)? {
                Incoming::Data(data) => break data,
                Incoming::Pong(_) => {}
                Incoming::Closed(reason) => return Err(closed(Some(reason.code))),
            }
        };
        if let Some(frame) = decoder.frame(data.is_text())? {
            return Ok(frame);
        }
    }
}

pub(super) async fn send<S: AsyncRead + AsyncWrite + Unpin>(
    sender: &mut Sender<S>,
    payload: Value,
    deadline: Instant,
) -> Result<(), GatewayError> {
    let payload = payload.to_string();
    if payload.len() > MAX_SEND_BYTES {
        return Err(GatewayError::InvalidPayload);
    }
    before(deadline, async {
        sender.send_text_owned(payload).await?;
        sender.flush().await
    })
    .await?
    .map_err(socket_error)
}

pub(super) async fn close<S: AsyncRead + AsyncWrite + Unpin>(
    sender: &mut Sender<S>,
    deadline: Instant,
) -> Result<(), GatewayError> {
    before(deadline, sender.close())
        .await?
        .map_err(socket_error)
}

pub(super) async fn before<F: Future>(
    deadline: Instant,
    task: F,
) -> Result<F::Output, GatewayError> {
    match select(Timer::at(deadline), pin!(task)).await {
        Either::Left(_) => Err(GatewayError::TimedOut),
        Either::Right((result, _)) => Ok(result),
    }
}

fn socket_error(error: connection::Error) -> GatewayError {
    match error {
        connection::Error::Closed => closed(None),
        connection::Error::Io(_) => GatewayError::Transport,
        _ => GatewayError::InvalidPayload,
    }
}

fn closed(code: Option<u16>) -> GatewayError {
    let recovery = match code {
        Some(4004 | 4010..=4014) => Recovery::Stop,
        Some(1000 | 1001 | 4007 | 4009) => Recovery::Identify,
        _ => Recovery::Resume,
    };
    GatewayError::Closed { code, recovery }
}

/// Bounds bytes read by the upgrade handshake before reading WebSocket frames.
pub(super) struct UpgradeIo<T> {
    stream: T,
    remaining: Option<usize>,
}

impl<T: AsyncRead + Unpin> AsyncRead for UpgradeIo<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        output: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if let Some(remaining) = &mut this.remaining {
            if *remaining == 0 && !output.is_empty() {
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "WebSocket upgrade exceeds byte limit",
                )));
            }
            let limit = output.len().min(*remaining);
            let read = ready!(Pin::new(&mut this.stream).poll_read(cx, &mut output[..limit]))?;
            *remaining -= read;
            Poll::Ready(Ok(read))
        } else {
            Pin::new(&mut this.stream).poll_read(cx, output)
        }
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for UpgradeIo<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().stream).poll_write(cx, bytes)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_close(cx)
    }
}
