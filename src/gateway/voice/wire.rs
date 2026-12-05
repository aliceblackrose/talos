use std::{
    future::Future,
    time::{Duration, Instant},
};

use futures_util::io::{AsyncRead, AsyncWrite};
use serde::Deserialize;
use serde_json::{Value, json};
use soketto::{
    Incoming,
    connection::{Error as SocketError, Receiver, Sender},
};

use super::{VoiceError, VoiceResult};
use crate::gateway::{GatewayError, socket};

pub(super) const MAX_MESSAGE: usize = 1024 * 1024;
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) enum Outgoing {
    Json(u8, Value),
    Binary(u8, Vec<u8>),
}

pub(super) enum IncomingMessage {
    Json {
        op: u8,
        data: Value,
        seq: Option<u16>,
    },
    Binary {
        op: u8,
        data: Vec<u8>,
        seq: u16,
    },
}

impl IncomingMessage {
    pub(super) fn sequence(&self) -> Option<u16> {
        match self {
            Self::Json { seq, .. } => *seq,
            Self::Binary { seq, .. } => Some(*seq),
        }
    }

    fn decode(text: bool, mut buffer: Vec<u8>) -> VoiceResult<Self> {
        if text {
            #[derive(Deserialize)]
            struct Envelope {
                op: u8,
                #[serde(default)]
                d: Value,
                seq: Option<u16>,
            }
            let envelope: Envelope =
                serde_json::from_slice(&buffer).map_err(|_| VoiceError::InvalidPayload)?;
            Ok(Self::Json {
                op: envelope.op,
                data: envelope.d,
                seq: envelope.seq,
            })
        } else {
            let [high, low, op, ..] = buffer.as_slice() else {
                return Err(VoiceError::InvalidPayload);
            };
            let seq = u16::from_be_bytes([*high, *low]);
            let op = *op;
            buffer.drain(..3);
            Ok(Self::Binary {
                op,
                data: buffer,
                seq,
            })
        }
    }
}

pub(super) async fn receive<S: AsyncRead + AsyncWrite + Unpin>(
    receiver: &mut Receiver<S>,
) -> VoiceResult<IncomingMessage> {
    let mut buffer = Vec::new();
    loop {
        match receiver.receive(&mut buffer).await.map_err(socket_error)? {
            Incoming::Data(data) => return IncomingMessage::decode(data.is_text(), buffer),
            Incoming::Closed(reason) => return Err(VoiceError::Closed(Some(reason.code))),
            Incoming::Pong(_) => {}
        }
    }
}

pub(super) async fn send<S: AsyncRead + AsyncWrite + Unpin>(
    sender: &mut Sender<S>,
    message: Outgoing,
) -> VoiceResult<()> {
    before(Instant::now() + WRITE_TIMEOUT, async {
        match message {
            Outgoing::Json(op, data) => {
                let text = json!({"op":op,"d":data}).to_string();
                if text.len() > MAX_MESSAGE {
                    return Err(VoiceError::InvalidPayload);
                }
                sender.send_text_owned(text).await.map_err(socket_error)?;
            }
            Outgoing::Binary(op, data) => {
                if data.len() >= MAX_MESSAGE {
                    return Err(VoiceError::InvalidPayload);
                }
                let mut bytes = Vec::with_capacity(data.len() + 1);
                bytes.push(op);
                bytes.extend_from_slice(&data);
                sender
                    .send_binary_mut(&mut bytes)
                    .await
                    .map_err(socket_error)?;
            }
        }
        sender.flush().await.map_err(socket_error)
    })
    .await?
}

pub(super) async fn close<S: AsyncRead + AsyncWrite + Unpin>(
    sender: &mut Sender<S>,
) -> VoiceResult<()> {
    before(Instant::now() + WRITE_TIMEOUT, sender.close())
        .await?
        .map_err(socket_error)
}

pub(super) async fn before<F: Future>(deadline: Instant, future: F) -> VoiceResult<F::Output> {
    socket::before(deadline, future)
        .await
        .map_err(|_| VoiceError::TimedOut)
}

fn socket_error(error: SocketError) -> VoiceError {
    match error {
        SocketError::Io(_) => VoiceError::Transport,
        SocketError::Closed => VoiceError::Closed(None),
        _ => VoiceError::InvalidPayload,
    }
}

pub(super) fn connect_error(error: GatewayError) -> VoiceError {
    match error {
        GatewayError::TimedOut => VoiceError::TimedOut,
        GatewayError::Transport => VoiceError::Transport,
        _ => VoiceError::Gateway(error),
    }
}
