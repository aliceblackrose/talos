use async_net::{TcpListener, TcpStream, UdpSocket};
use futures_util::future::join;
use soketto::handshake::{Server, server::Response};

use super::{media::Mode, wire::IncomingMessage, *};
use crate::{ChannelId, GuildId, gateway::Dispatch};

fn event(name: &str, sequence: u64, data: Value) -> Dispatch {
    Dispatch {
        name: name.to_owned(),
        sequence,
        data,
    }
}

fn voice_state(sequence: u64, user: UserId) -> Dispatch {
    event(
        "VOICE_STATE_UPDATE",
        sequence,
        json!({"guild_id":"5","channel_id":"42","user_id":user,"session_id":"fixture-session"}),
    )
}

fn voice_server(sequence: u64, endpoint: Value) -> Dispatch {
    event(
        "VOICE_SERVER_UPDATE",
        sequence,
        json!({"guild_id":"5","endpoint":endpoint,"token":"fixture-voice-token"}),
    )
}

fn joiner() -> VoiceJoin {
    VoiceJoin::new(
        GuildId::new(5).unwrap(),
        ChannelId::new(42).unwrap(),
        UserId::new(70).unwrap(),
        Some(2),
    )
}

pub(super) fn info() -> VoiceConnectionInfo {
    let mut join = joiner();
    let server = voice_server(3, json!("voice-test.discord.media:2048"));
    assert!(join.observe(&server).unwrap().is_none());
    join.observe(&voice_state(4, UserId::new(70).unwrap()))
        .unwrap()
        .unwrap()
}

#[test]
fn join_matches_both_dispatches_and_rejects_stale_or_untrusted_endpoints() {
    let mut join = joiner();
    let server = voice_server(4, json!("voice-test.discord.media:2048"));
    let user = UserId::new(70).unwrap();
    assert!(join.observe(&voice_state(2, user)).unwrap().is_none());
    assert!(join.observe(&server).unwrap().is_none());
    assert!(
        join.observe(&voice_state(5, UserId::new(71).unwrap()))
            .unwrap()
            .is_none()
    );
    assert!(
        join.observe(&voice_server(6, Value::Null))
            .unwrap()
            .is_none()
    );
    assert!(join.observe(&voice_state(7, user)).unwrap().is_none());
    for endpoint in [
        "discord.media",
        "local.discord.media.bad",
        "local.discord.media@127.0.0.1",
        "local.discord.media:0",
        "local.discord.media/path",
    ] {
        assert!(matches!(
            join.observe(&voice_server(8, json!(endpoint))),
            Err(VoiceError::InvalidEndpoint)
        ));
    }
    let credentials = join
        .observe(&voice_server(9, json!("VOICE-TEST.discord.media:2048")))
        .unwrap()
        .unwrap();
    assert_eq!(credentials.endpoint.host, "voice-test.discord.media");
    assert_eq!(credentials.endpoint.port, 2048);
    assert!(!format!("{credentials:?}").contains("fixture"));
    assert!(join.observe(&voice_state(10, user)).unwrap().is_none());
}

async fn accept(listener: &TcpListener) -> Connection<TcpStream> {
    let (stream, _) = listener.accept().await.unwrap();
    let mut server = Server::new(stream);
    let request = server.receive_request().await.unwrap();
    assert_eq!(request.path(), "/?v=8");
    let key = request.key();
    server
        .send_response(&Response::Accept {
            key,
            protocol: None,
        })
        .await
        .unwrap();
    let (sender, receiver) = server.into_builder().finish();
    Connection { sender, receiver }
}

async fn send_json(server: &mut Connection<TcpStream>, value: Value) {
    server
        .sender
        .send_text_owned(value.to_string())
        .await
        .unwrap();
    server.sender.flush().await.unwrap();
}

async fn send_binary(server: &mut Connection<TcpStream>, seq: u16, op: u8, data: &[u8]) {
    let mut frame = [seq.to_be_bytes().as_slice(), &[op], data].concat();
    server.sender.send_binary_mut(&mut frame).await.unwrap();
    server.sender.flush().await.unwrap();
}

async fn client_json(server: &mut Connection<TcpStream>) -> (u8, Value) {
    match wire::receive(&mut server.receiver).await.unwrap() {
        IncomingMessage::Json { op, data, .. } => (op, data),
        IncomingMessage::Binary { .. } => panic!("expected a JSON client frame"),
    }
}

const SSRC: u32 = 23;
const PEER_SSRC: u32 = 24;

#[test]
fn voice_gateway_discovers_udp_establishes_dave_and_resumes() {
    async_io::block_on(async {
        wire::before(Instant::now() + Duration::from_secs(8), async {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let addr = listener.local_addr().unwrap();
            let udp = UdpSocket::bind(("127.0.0.1", 0)).await.unwrap();
            let udp_addr = udp.local_addr().unwrap();
            let key = [7; 32];
            let peer = UserId::new(72).unwrap();
            let (sender, proposal) = e2ee::test_initial_group(ChannelId::new(42).unwrap(), peer);
            let mode = Mode::XChaCha20;
            join(
                async {
                    let mut client = VoiceSession::new(info()).unwrap();
                    let (audio, commands) = client.audio_control();
                    let stream = TcpStream::connect(addr).await.unwrap();
                    let mut connection = super::super::socket::upgrade_endpoint(
                        stream,
                        "localhost",
                        "/?v=8",
                        wire::MAX_MESSAGE,
                    )
                    .await
                    .unwrap();
                    let socket = Udp::bind(SSRC, udp_addr, mode).await.unwrap();
                    client.begin_discovery(socket).await.unwrap();
                    let mut events = Vec::new();
                    let mut handle = |event| {
                        if event == VoiceEvent::EncryptionReady {
                            audio.send_opus(vec![0xf8, 1, 2, 3], 960).unwrap();
                            audio.finish_speaking().unwrap();
                        }
                        if event == VoiceEvent::Resumed {
                            audio.send_opus(vec![0xf8, 4, 5, 6], 960).unwrap();
                        }
                        let done = event == VoiceEvent::Disconnected(peer);
                        events.push(event);
                        if done {
                            ControlFlow::Break(())
                        } else {
                            ControlFlow::Continue(())
                        }
                    };
                    let closed = client
                        .drive(&mut connection, &commands, false, &mut handle)
                        .await
                        .unwrap_err();
                    assert!(can_resume(closed), "{closed}");
                    assert!(client.resumable());

                    let stream = TcpStream::connect(addr).await.unwrap();
                    let mut connection = super::super::socket::upgrade_endpoint(
                        stream,
                        "localhost",
                        "/?v=8",
                        wire::MAX_MESSAGE,
                    )
                    .await
                    .unwrap();
                    client
                        .drive(&mut connection, &commands, true, &mut handle)
                        .await
                        .unwrap();
                    assert_eq!(events[0], VoiceEvent::Ready { ssrc: SSRC });
                    assert_eq!(
                        events[1],
                        VoiceEvent::Speaking {
                            user_id: peer,
                            ssrc: PEER_SSRC,
                            flags: 1
                        }
                    );
                    assert_eq!(events[2], VoiceEvent::EncryptionReady);
                    let VoiceEvent::Audio(packet) = &events[3] else {
                        panic!("expected authenticated audio");
                    };
                    assert_eq!(packet.user_id, peer);
                    assert_eq!(packet.opus, SILENCE);
                    assert_eq!(events[4], VoiceEvent::Resumed);
                    assert_eq!(events[5], VoiceEvent::Disconnected(peer));
                    assert_eq!(client.sequence, Some(7));
                },
                async {
                    let mut server = accept(&listener).await;
                    let (op, identify) = client_json(&mut server).await;
                    assert_eq!(op, 0);
                    assert_eq!(identify["max_dave_protocol_version"], 1);
                    assert_eq!(identify["user_id"], "70");
                    send_json(
                        &mut server,
                        json!({"op":8,"d":{"v":8,"heartbeat_interval":1000}}),
                    )
                    .await;

                    let mut datagram = [0; MAX_DATAGRAM];
                    let (len, client_addr) = udp.recv_from(&mut datagram).await.unwrap();
                    assert_eq!(len, 74);
                    assert_eq!(&datagram[..8], &[0, 1, 0, 70, 0, 0, 0, SSRC as u8]);
                    datagram[1] = 2;
                    datagram[8..17].copy_from_slice(b"127.0.0.1");
                    datagram[72..74].copy_from_slice(&client_addr.port().to_be_bytes());
                    udp.send_to(&datagram[..len], client_addr).await.unwrap();

                    let (op, selected) = client_json(&mut server).await;
                    assert_eq!(op, 1);
                    assert_eq!(selected["protocol"], "udp");
                    assert_eq!(selected["data"]["port"], client_addr.port());
                    assert_eq!(selected["data"]["mode"], mode.name());

                    send_json(
                        &mut server,
                        json!({"op":4,"d":{
                            "mode":mode.name(),"dave_protocol_version":1,"secret_key":key
                        }}),
                    )
                    .await;
                    let mut package = Vec::new();
                    let received = server.receiver.receive(&mut package).await.unwrap();
                    assert!(matches!(received, soketto::Incoming::Data(data) if !data.is_text()));
                    assert_eq!(package[0], 26);
                    assert!(package.len() > 1);
                    send_json(
                        &mut server,
                        json!({"op":11,"seq":1,"d":{"user_ids":[peer]}}),
                    )
                    .await;
                    send_binary(&mut server, 2, 25, &sender).await;
                    send_json(
                        &mut server,
                        json!({"op":5,"seq":3,"d":{"user_id":peer,
                        "ssrc":PEER_SSRC,"speaking":1}}),
                    )
                    .await;
                    send_binary(&mut server, 4, 27, &proposal).await;
                    let mut commit_welcome = Vec::new();
                    server.receiver.receive(&mut commit_welcome).await.unwrap();
                    assert_eq!(commit_welcome[0], 28);
                    // Echo the commit on its own, as Discord does.
                    let commit = [[0, 5].as_slice(), commit_part(&commit_welcome[1..])].concat();
                    send_binary(&mut server, 5, 29, &commit).await;
                    assert_eq!(
                        client_json(&mut server).await,
                        (23, json!({"transition_id":5}))
                    );
                    send_json(
                        &mut server,
                        json!({"op":22,"seq":6,"d":{"transition_id":5}}),
                    )
                    .await;
                    let (op, speaking) = client_json(&mut server).await;
                    assert_eq!(op, 5);
                    assert_eq!(speaking["speaking"], 1);

                    let mut transport = Transport::new(mode, Zeroizing::new(key)).unwrap();
                    let (len, _) = udp.recv_from(&mut datagram).await.unwrap();
                    let audio = transport.decode(&datagram[..len]).unwrap();
                    assert_eq!(audio.ssrc, SSRC);
                    assert!(audio.payload.ends_with(&[0xfa, 0xfa]));
                    assert_ne!(audio.payload, [0xf8, 1, 2, 3]);

                    let silence = transport.encode(PEER_SSRC, 960, &SILENCE).unwrap();
                    udp.send_to(&silence, client_addr).await.unwrap();
                    for _ in 0..5 {
                        let (len, _) = udp.recv_from(&mut datagram).await.unwrap();
                        let silence = transport.decode(&datagram[..len]).unwrap();
                        assert!(silence.payload.ends_with(&[0xfa, 0xfa]));
                        assert_eq!(silence.ssrc, SSRC);
                    }
                    let (op, speaking) = client_json(&mut server).await;
                    assert_eq!(op, 5);
                    assert_eq!(speaking["speaking"], 0);
                    let (op, heartbeat) = client_json(&mut server).await;
                    assert_eq!(op, 3);
                    assert_eq!(heartbeat["seq_ack"], 6);
                    send_json(&mut server, json!({"op":6,"d":{"t":heartbeat["t"]}})).await;
                    drop(server);

                    let mut server = accept(&listener).await;
                    let (op, resume) = client_json(&mut server).await;
                    assert_eq!(op, 7);
                    assert_eq!(resume["seq_ack"], 6);
                    send_json(
                        &mut server,
                        json!({"op":8,"d":{"v":8,"heartbeat_interval":1000}}),
                    )
                    .await;
                    send_json(&mut server, json!({"op":9,"d":{}})).await;
                    let (op, speaking) = client_json(&mut server).await;
                    assert_eq!(op, 5);
                    assert_eq!(speaking["speaking"], 1);
                    let (len, resumed_addr) = udp.recv_from(&mut datagram).await.unwrap();
                    assert_eq!(resumed_addr, client_addr);
                    let resumed = transport.decode(&datagram[..len]).unwrap();
                    assert_eq!(resumed.sequence, audio.sequence.wrapping_add(6));
                    assert!(resumed.payload.ends_with(&[0xfa, 0xfa]));
                    send_json(&mut server, json!({"op":13,"seq":7,"d":{"user_id":peer}})).await;
                    let mut buffer = Vec::new();
                    assert!(matches!(
                        server.receiver.receive(&mut buffer).await.unwrap(),
                        soketto::Incoming::Closed(_)
                    ));
                },
            )
            .await;
        })
        .await
        .unwrap();
    });
}

pub(super) fn commit_part(bundle: &[u8]) -> &[u8] {
    use openmls::prelude::MlsMessageIn;
    use tls_codec::DeserializeBytes;
    let (_, welcome) = MlsMessageIn::tls_deserialize_bytes(bundle).unwrap();
    &bundle[..bundle.len() - welcome.len()]
}
