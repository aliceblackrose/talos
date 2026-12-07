use async_net::{TcpListener, TcpStream};
use futures_util::future::join;
use soketto::handshake::{Server, server::Response};

use super::*;
use crate::{Application, BotToken, GuildId, rest::SessionStartLimit};

const TEST_TOKEN: &str = "fixture.only";

fn rest() -> RestClient {
    RestClient::new(
        &Application::new(ApplicationId::new(42).unwrap()),
        BotToken::new(TEST_TOKEN.to_owned()).unwrap(),
    )
    .unwrap()
}

fn gateway(rest: &RestClient) -> Gateway<'_> {
    let now = Instant::now();
    rest.identify_admission
        .lock()
        .unwrap()
        .observe(
            Shard::single(),
            &SessionStartLimit {
                total: 10,
                remaining: 10,
                reset_after: 60_000,
                max_concurrency: 1,
            },
            now,
            now,
        )
        .unwrap();
    Gateway {
        rest,
        intents: Intents::GUILDS,
        shard: Shard::single(),
        compression: GatewayCompression::None,
        initial_host: Some(GatewayHost::parse("wss://gateway.discord.gg").unwrap()),
        session: None,
    }
}

async fn accept(listener: &TcpListener) -> Connection<TcpStream> {
    let (stream, _) = listener.accept().await.unwrap();
    let mut server = Server::new(stream);
    let request = server.receive_request().await.unwrap();
    assert_eq!(request.path(), "/?v=10&encoding=json");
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

async fn send(server: &mut Connection<TcpStream>, frame: Value) {
    socket::send(
        &mut server.sender,
        frame,
        Instant::now() + Duration::from_secs(2),
    )
    .await
    .unwrap();
}

async fn read(server: &mut Connection<TcpStream>) -> Value {
    let mut buffer = Vec::new();
    server.receiver.receive_data(&mut buffer).await.unwrap();
    serde_json::from_slice(&buffer).unwrap()
}

#[test]
#[ignore = "manual check against Discord's public Gateway"]
fn live_gateway_hello() {
    async_io::block_on(async {
        let host = GatewayHost::parse("wss://gateway.discord.gg").unwrap();
        for mode in [
            GatewayCompression::None,
            GatewayCompression::ZlibStream,
            #[cfg(feature = "gateway-zstd")]
            GatewayCompression::ZstdStream,
        ] {
            let mut connection = Connection::connect(&host, mode)
                .await
                .unwrap_or_else(|error| panic!("{mode:?} connection: {error}"));
            let mut decoder = compression::Decoder::new(mode).unwrap();
            let frame = before(
                Instant::now() + HELLO_TIMEOUT,
                socket::receive(&mut connection.receiver, &mut decoder),
            )
            .await
            .and_then(|result| result)
            .unwrap_or_else(|error| panic!("{mode:?} HELLO: {error}"));
            assert_eq!(frame.op, 10, "{mode:?} HELLO opcode");
            let hello: Hello = serde_json::from_value(frame.data).unwrap();
            assert!((1..=MAX_HEARTBEAT_MS).contains(&hello.heartbeat_interval));
            println!("Verified Discord Gateway HELLO with {mode:?}.");
        }
    });
}

#[test]
fn websocket_session_identifies_heartbeats_and_resumes_in_sequence() {
    let rest = rest();
    let mut gateway = gateway(&rest);
    async_io::block_on(async {
        before(Instant::now() + Duration::from_secs(5), async {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let address = listener.local_addr().unwrap();
            join(
                async {
                    let client = TcpStream::connect(address).await.unwrap();
                    let mut socket = socket::upgrade(client, "localhost", GatewayCompression::None).await.unwrap();
                    let (_, identify) = gateway.start().unwrap();
                    let result = gateway.drive(&mut socket, identify, &mut |event| {
                        assert_eq!(event.name, "READY");
                        assert_eq!(event.sequence, 1);
                        assert!(event.data.get("session_id").is_none());
                        ControlFlow::Continue(())
                    }, #[cfg(feature = "voice")] None).await;
                    assert_eq!(gateway.finish(result), Err(GatewayError::Reconnect { recovery: Recovery::Resume }));
                    assert!(gateway.can_resume());

                    let client = TcpStream::connect(address).await.unwrap();
                    let mut socket = socket::upgrade(client, "localhost", GatewayCompression::None).await.unwrap();
                    let (_, resume) = gateway.start().unwrap();
                    let mut dispatches = Vec::new();
                    let result = gateway.drive(&mut socket, resume, &mut |event| {
                        let stop = event.name == "RESUMED";
                        dispatches.push((event.name, event.sequence));
                        if stop { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
                    }, #[cfg(feature = "voice")] None).await;
                    assert_eq!(gateway.finish(result), Ok(()));
                    assert_eq!(dispatches, [("MESSAGE_CREATE".to_owned(), 2), ("RESUMED".to_owned(), 3)]);
                    assert!(!gateway.can_resume());
                    assert!(matches!(gateway.start(), Err(GatewayError::IdentifyRequired)));
                },
                async {
                    let mut server = accept(&listener).await;
                    send(&mut server, json!({"op":10,"d":{"heartbeat_interval":30_000}})).await;
                    let identify = read(&mut server).await;
                    assert_eq!(identify["op"], 2);
                    assert_eq!(identify["d"]["token"], TEST_TOKEN);
                    assert_eq!(identify["d"]["intents"], 1);
                    assert_eq!(identify["d"]["shard"], json!([0,1]));
                    send(&mut server, json!({"op":0,"s":1,"t":"READY","d":{
                        "application":{"id":"42"},
                        "resume_gateway_url":"wss://gateway-us-east1-b.discord.gg",
                        "session_id":"local-session"
                    }})).await;
                    send(&mut server, json!({"op":1})).await;
                    let mut heartbeat = read(&mut server).await;
                    if heartbeat == json!({"op":1,"d":null}) {
                        send(&mut server, json!({"op":11})).await;
                        heartbeat = read(&mut server).await;
                    }
                    assert_eq!(heartbeat, json!({"op":1,"d":1}));
                    send(&mut server, json!({"op":11})).await;
                    send(&mut server, json!({"op":7})).await;

                    let mut server = accept(&listener).await;
                    send(&mut server, json!({"op":10,"d":{"heartbeat_interval":30_000}})).await;
                    assert_eq!(
                        read(&mut server).await,
                        json!({"op":6,"d":{"token":TEST_TOKEN,"session_id":"local-session","seq":1}})
                    );
                    send(&mut server, json!({"op":0,"s":2,"t":"MESSAGE_CREATE","d":{"content":"fixture"}})).await;
                    send(&mut server, json!({"op":0,"s":3,"t":"RESUMED","d":{}})).await;
                    let mut buffer = Vec::new();
                    loop {
                        if matches!(server.receiver.receive(&mut buffer).await.unwrap(), soketto::Incoming::Closed(_)) {
                            break;
                        }
                        buffer.clear();
                    }
                },
            ).await;
        }).await.unwrap();
    });
}

#[test]
fn identify_admission_separates_concurrency_buckets_and_preserves_spent_quota() {
    let now = Instant::now();
    let zero = Shard::new(0, 3).unwrap();
    let one = Shard::new(1, 3).unwrap();
    let two = Shard::new(2, 3).unwrap();
    assert_eq!(Shard::new(3, 3), Err(GatewayError::InvalidShard));
    assert!(two.contains_guild(GuildId::new((2 << 22) + 9).unwrap()));
    assert!(!zero.contains_guild(GuildId::new((2 << 22) + 9).unwrap()));
    let mut admission = IdentifyAdmission::default();
    let limit = SessionStartLimit {
        remaining: 3,
        total: 3,
        reset_after: 60_000,
        max_concurrency: 2,
    };
    admission.observe(zero, &limit, now, now).unwrap();
    let reservation = admission.reserve(zero, now).unwrap();
    assert!(admission.reserve(one, now).is_ok());
    assert!(matches!(
        admission.reserve(two, now),
        Err(GatewayError::IdentifyRateLimited { .. })
    ));
    admission.finish_write(reservation, now);
    let later = now + Duration::from_secs(5);
    assert!(admission.reserve(two, later).is_ok());
    admission.observe(zero, &limit, later, later).unwrap();
    assert!(matches!(
        admission.reserve(zero, later),
        Err(GatewayError::SessionStartLimited { .. })
    ));
    assert_eq!(
        admission.observe(Shard::single(), &limit, later, later),
        Err(GatewayError::ShardCountConflict)
    );
    assert!(matches!(
        admission.reserve(zero, now + Duration::from_secs(70)),
        Err(GatewayError::IdentifyRequired)
    ));
}

#[test]
fn identify_accepts_full_idle_quota_without_restoring_a_reserved_slot() {
    let now = Instant::now();
    let shard = Shard::single();
    let mut admission = IdentifyAdmission::default();
    let mut limit = SessionStartLimit {
        total: 2,
        remaining: 2,
        reset_after: 0,
        max_concurrency: 1,
    };
    admission.observe(shard, &limit, now, now).unwrap();
    let slot = admission.reserve(shard, now).unwrap();
    admission.finish_write(slot, now);

    let later = now + Duration::from_secs(60);
    assert_eq!(
        admission.reserve(shard, later).err(),
        Some(GatewayError::IdentifyRequired)
    );
    admission.observe(shard, &limit, later, later).unwrap();
    admission.reserve(shard, later).unwrap();
    assert_eq!(
        admission.reserve(shard, later).err(),
        Some(GatewayError::IdentifyRequired)
    );

    for invalid_remaining in [0, 1] {
        limit.remaining = invalid_remaining;
        assert_eq!(
            admission.observe(shard, &limit, later, later),
            Err(GatewayError::InvalidDiscovery)
        );
    }
    limit.reset_after = 60_000;
    admission.observe(shard, &limit, later, later).unwrap();
    assert_eq!(
        admission.reserve(shard, later).err(),
        Some(GatewayError::SessionStartLimited {
            retry_after: Duration::from_secs(60),
        })
    );
}

#[test]
fn identify_replenishes_quota_only_from_discovery_started_after_the_reset() {
    let now = Instant::now();
    let shard = Shard::single();
    let mut admission = IdentifyAdmission::default();
    let limit = SessionStartLimit {
        total: 1,
        remaining: 1,
        reset_after: 60_000,
        max_concurrency: 1,
    };
    let received = now + Duration::from_secs(2);
    admission.observe(shard, &limit, now, received).unwrap();
    let boundary = now + Duration::from_secs(57);
    assert_eq!(
        admission.reserve(shard, boundary).err(),
        Some(GatewayError::SessionStartLimited {
            retry_after: Duration::from_secs(5),
        })
    );
    admission.reserve(shard, received).unwrap();
    let after_reset = received + Duration::from_secs(60);
    let idle = SessionStartLimit {
        reset_after: 0,
        ..limit
    };
    let near_reset = after_reset - Duration::from_secs(1);
    // A request within the network timing uncertainty can already see the
    // next countdown. It neither restores the slot nor postpones rediscovery.
    admission
        .observe(shard, &limit, near_reset, near_reset)
        .unwrap();
    assert_eq!(
        admission.reserve(shard, near_reset).err(),
        Some(GatewayError::SessionStartLimited {
            retry_after: Duration::from_secs(1),
        })
    );
    assert_eq!(
        admission.observe(shard, &idle, near_reset, after_reset),
        Err(GatewayError::IdentifyRequired)
    );
    admission
        .observe(shard, &idle, after_reset, after_reset)
        .unwrap();
    assert_eq!(
        admission.observe(shard, &limit, now, after_reset),
        Err(GatewayError::IdentifyRequired)
    );
    admission.reserve(shard, after_reset).unwrap();
}

#[test]
fn readiness_cannot_bind_a_session_to_the_wrong_shard() {
    let rest = rest();
    let mut gateway = gateway(&rest);
    gateway.shard = Shard::new(1, 3).unwrap();
    let (_, identify) = gateway.start().unwrap();
    assert_eq!(identify["d"]["shard"], json!([1, 3]));
    let payload = |shard| Frame {
        op: 0,
        name: Some("READY".into()),
        sequence: Some(1),
        data: json!({"application":{"id":"42"},"session_id":"fixture","resume_gateway_url":"wss://gateway.discord.gg","shard":shard}),
    };
    assert!(matches!(
        gateway.track_dispatch(payload([0, 3]), &mut None),
        Err(GatewayError::ShardMismatch)
    ));
    assert!(!gateway.can_resume());
    assert!(gateway.track_dispatch(payload([1, 3]), &mut None).is_ok());
    assert!(gateway.can_resume());
}

#[test]
fn resume_policy_is_bounded_and_excludes_fresh_identify_and_fatal_failures() {
    let policy = ResumePolicy::new(4, Duration::from_secs(1), Duration::from_secs(3)).unwrap();
    assert_eq!(
        policy.delays().collect::<Vec<_>>(),
        [1, 2, 3, 3].map(Duration::from_secs)
    );
    assert_eq!(
        ResumePolicy::new(0, Duration::from_secs(1), Duration::from_secs(3)),
        Err(GatewayError::InvalidResumePolicy)
    );
    assert!(can_retry_resume(GatewayError::HeartbeatTimeout));
    assert!(can_retry_resume(GatewayError::Reconnect {
        recovery: Recovery::Resume
    }));
    assert!(!can_retry_resume(GatewayError::Reconnect {
        recovery: Recovery::Identify
    }));
    assert!(!can_retry_resume(GatewayError::Closed {
        code: Some(4004),
        recovery: Recovery::Stop
    }));
}

#[test]
fn rejects_untrusted_gateway_urls_and_ready_identity() {
    for url in [
        "ws://gateway.discord.gg",
        "wss://gateway.discord.gg.evil.invalid",
        "wss://evil.invalid/gateway.discord.gg",
        "wss://name@gateway.discord.gg",
        "wss://gateway.discord.gg:8443",
        "wss://gateway.discord.gg:65536",
        "wss://gateway.discord.gg:invalid",
        "wss://gateway.discord.gg/?encoding=etf",
        "wss://gateway.discord.gg/#fragment",
    ] {
        assert!(
            matches!(GatewayHost::parse(url), Err(GatewayError::InvalidUrl)),
            "{url}"
        );
    }
    assert!(GatewayHost::parse("wss://gateway.discord.gg:443").is_ok());
    let rest = rest();
    let mut gateway = gateway(&rest);
    let wrong_ready = serde_json::from_value(json!({"op":0,"s":1,"t":"READY","d":{
        "application":{"id":"43"},
        "resume_gateway_url":"wss://gateway.discord.gg",
        "session_id":"local-session"
    }}))
    .unwrap();
    assert!(matches!(
        gateway.track_dispatch(wrong_ready, &mut None),
        Err(GatewayError::IdentityMismatch)
    ));
    assert!(!gateway.can_resume());
}

#[test]
fn a_second_interval_without_ack_fails_and_invalid_session_discards_resume_state() {
    let now = Instant::now();
    let interval = Duration::from_secs(41);
    let mut heartbeat = Heartbeat {
        interval,
        due: now,
        ack_deadline: None,
    };
    assert_eq!(heartbeat.schedule(now), Ok(()));
    assert_eq!(heartbeat.due, now + interval);
    heartbeat.ack_deadline = Some(now + interval);
    assert_eq!(
        heartbeat.schedule(now + interval),
        Err(GatewayError::HeartbeatTimeout)
    );

    let rest = rest();
    let mut gateway = gateway(&rest);
    gateway.session = Some(Session {
        id: "fixture-session".into(),
        host: GatewayHost::parse("wss://gateway.discord.gg").unwrap(),
        sequence: 4,
    });
    assert!(gateway.can_resume());
    let error = gateway.reconnect(false);
    assert_eq!(
        error,
        GatewayError::Reconnect {
            recovery: Recovery::Identify
        }
    );
    assert_eq!(gateway.finish(Err(error)), Err(error));
    assert!(!gateway.can_resume());
}

#[test]
fn a_server_requested_heartbeat_near_the_tick_has_time_to_be_acknowledged() {
    let now = Instant::now();
    let interval = Duration::from_secs(41);
    let ack_deadline = now + interval - Duration::from_millis(10);
    let mut heartbeat = Heartbeat {
        interval,
        due: now,
        ack_deadline: Some(ack_deadline),
    };
    assert_eq!(heartbeat.schedule(now), Ok(()));
    assert_eq!(heartbeat.deadline(), ack_deadline);
    assert_eq!(
        heartbeat.schedule(ack_deadline),
        Err(GatewayError::HeartbeatTimeout)
    );
}

#[test]
fn message_dispatches_decode_into_the_rest_message_model() {
    let mut event = Dispatch {
        name: "MESSAGE_CREATE".into(),
        sequence: 12,
        data: json!({"id":"80","channel_id":"71","author":{"id":"24","username":"fixture"},"content":"hello"}),
    };
    let message = event.message_create().unwrap().unwrap();
    assert_eq!(message.id.get(), 80);
    assert_eq!(message.channel_id.get(), 71);
    event.data = json!({"content":"missing message identity"});
    assert_eq!(event.message_create(), Err(GatewayError::InvalidPayload));
    event.name = "RESUMED".into();
    assert_eq!(event.message_create(), Ok(None));
}

#[cfg(feature = "voice")]
#[test]
fn voice_state_changes_use_gateway_opcode_four_after_ready() {
    let rest = rest();
    let mut gateway = gateway(&rest);
    gateway.intents = Intents::GUILDS.union(Intents::GUILD_VOICE_STATES);
    let guild = GuildId::new(5).unwrap();
    let channel = crate::ChannelId::new(42).unwrap();
    let (voice, commands) = gateway.voice_control();
    voice.join(guild, channel, true, false).unwrap();
    async_io::block_on(async {
        before(Instant::now() + Duration::from_secs(5), async {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let address = listener.local_addr().unwrap();
            join(
                async {
                    let stream = TcpStream::connect(address).await.unwrap();
                    let mut connection =
                        socket::upgrade(stream, "localhost", GatewayCompression::None)
                            .await
                            .unwrap();
                    let (_, identify) = gateway.start().unwrap();
                    gateway
                        .drive(
                            &mut connection,
                            identify,
                            &mut |event| {
                                if event.name == "READY" {
                                    assert_eq!(
                                        event.ready_user_id().unwrap(),
                                        Some(crate::UserId::new(70).unwrap())
                                    );
                                    return ControlFlow::Continue(());
                                }
                                let state = event.voice_state().unwrap().unwrap();
                                if state.channel_id.is_some() {
                                    voice.leave(guild).unwrap();
                                    ControlFlow::Continue(())
                                } else {
                                    ControlFlow::Break(())
                                }
                            },
                            Some(&commands),
                        )
                        .await
                        .unwrap();
                },
                async {
                    let mut server = accept(&listener).await;
                    send(
                        &mut server,
                        json!({"op":10,"d":{"heartbeat_interval":30_000}}),
                    )
                    .await;
                    let identify = read(&mut server).await;
                    assert_eq!(identify["d"]["intents"], 129);
                    send(
                        &mut server,
                        json!({"op":0,"s":1,"t":"READY","d":{
                            "user":{"id":"70"},"application":{"id":"42"},
                            "resume_gateway_url":"wss://gateway.discord.gg","session_id":"test"
                        }}),
                    )
                    .await;
                    assert_eq!(
                        read(&mut server).await,
                        json!({"op":4,"d":{
                            "guild_id":"5","channel_id":"42","self_mute":true,"self_deaf":false
                        }})
                    );
                    send(
                        &mut server,
                        json!({"op":0,"s":2,"t":"VOICE_STATE_UPDATE","d":{
                            "guild_id":"5","channel_id":"42","user_id":"70"
                        }}),
                    )
                    .await;
                    assert_eq!(
                        read(&mut server).await,
                        json!({"op":4,"d":{
                            "guild_id":"5","channel_id":null,"self_mute":false,"self_deaf":false
                        }})
                    );
                    send(
                        &mut server,
                        json!({"op":0,"s":3,"t":"VOICE_STATE_UPDATE","d":{
                            "guild_id":"5","channel_id":null,"user_id":"70"
                        }}),
                    )
                    .await;
                    assert!(matches!(
                        server.receiver.receive(&mut Vec::new()).await.unwrap(),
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
