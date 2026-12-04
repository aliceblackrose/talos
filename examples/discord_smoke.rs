//! A loopback adapter for verifying interactions in a dedicated Discord guild.

use std::{
    collections::HashMap,
    env,
    error::Error,
    io::{self, Read},
    sync::mpsc::{Receiver, SyncSender, channel, sync_channel},
    thread,
    time::Instant,
};

use talos::{
    Application, BotToken, CommandId, GuildId, InteractionId,
    interactions::{
        CommandDispatcher, CommandMessage, CommandResponse, DeferredVisibility,
        InteractionResponse, InteractionToken, MAX_BODY_BYTES, MessageUpdate,
    },
    rest::{ChatInputCommand, CommandScope, InteractionWebhooks, RestClient},
};
use tiny_http::{Header, Method, Request, Response, Server};

const LISTEN: &str = "127.0.0.1:8787";
const COMMAND_NAME: &str = "talos-smoke";
const DESCRIPTION: &str = "Verify a deferred Talos interaction in this test guild";
const MAX_DELIVERIES: usize = 1024;

type ExampleResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

fn main() -> ExampleResult<()> {
    let mut args = env::args_os().skip(1);
    match (
        args.next().and_then(|arg| arg.into_string().ok()),
        args.next(),
    ) {
        (Some(mode), None) if mode == "register" => register(),
        (Some(mode), None) if mode == "serve" => serve(),
        _ => Err(io::Error::other("usage: discord_smoke <register|serve>").into()),
    }
}

fn register() -> ExampleResult<()> {
    let guild: GuildId = env::var("TALOS_TEST_GUILD_ID")?.parse()?;
    let application = Application::from_env()?;
    let rest = RestClient::new(&application, BotToken::from_env()?)?;
    rest.current_application()?;
    let scope = CommandScope::Guild(guild);
    let registered = rest.commands(scope)?;
    let id = match registered
        .iter()
        .find(|command| command.name == COMMAND_NAME)
    {
        Some(command)
            if command.kind == 1
                && command.description == DESCRIPTION
                && command.options.is_empty() =>
        {
            command.id
        }
        Some(_) => return Err(io::Error::other("test command name is already in use").into()),
        None => {
            rest.create_command(scope, &ChatInputCommand::new(COMMAND_NAME, DESCRIPTION)?)?
                .id
        }
    };
    println!("{id}");
    Ok(())
}

fn dispatcher(application: &Application, command: CommandId) -> ExampleResult<CommandDispatcher> {
    let mut dispatcher = CommandDispatcher::new(application)?;
    dispatcher.register_command_response(command, |_| {
        Ok(CommandResponse::Deferred(DeferredVisibility::Ephemeral))
    })?;
    Ok(dispatcher)
}

fn serve() -> ExampleResult<()> {
    let application = Application::from_env()?;
    let command = env::var("TALOS_TEST_COMMAND_ID")?.parse()?;
    let dispatcher = dispatcher(&application, command)?;
    let original = MessageUpdate::new("Talos finished the deferred response.")?;
    let followup = CommandMessage::new("Talos sent a follow-up.")?.ephemeral();
    let server = Server::http(LISTEN)?;
    let (work, jobs) = sync_channel::<Job>(4);
    let worker = thread::Builder::new()
        .name("talos-smoke-webhooks".into())
        .spawn(move || {
            let webhooks = InteractionWebhooks::new(&application);
            for job in jobs {
                if job.acknowledged.recv().is_err() {
                    continue;
                }
                let result =
                    webhooks
                        .after_callback(job.token, &job.callback)
                        .and_then(|mut session| {
                            session.edit_original(&original)?;
                            session.create_followup(&followup)
                        });
                match result {
                    Ok(_) => eprintln!("Edited the deferred response and sent a follow-up."),
                    Err(error) => eprintln!("Webhook smoke check failed. {error}"),
                }
            }
        })?;
    eprintln!("Listening on http://{LISTEN}/interactions");
    let mut deliveries = HashMap::new();
    for request in server.incoming_requests() {
        if handle(request, &dispatcher, &work, &mut deliveries).is_err() {
            eprintln!("Could not write the interaction response.");
        }
    }
    drop(work);
    worker
        .join()
        .map_err(|_| io::Error::other("webhook worker exited unexpectedly"))?;
    Ok(())
}

struct Job {
    token: InteractionToken,
    callback: InteractionResponse,
    acknowledged: Receiver<()>,
}

fn handle(
    mut request: Request,
    dispatcher: &CommandDispatcher,
    work: &SyncSender<Job>,
    deliveries: &mut HashMap<InteractionId, Instant>,
) -> io::Result<()> {
    if request.method() != &Method::Post || request.url() != "/interactions" {
        return request.respond(Response::empty(404));
    }
    let (Some(signature), Some(timestamp)) = (
        header_value(&request, "X-Signature-Ed25519").map(str::to_owned),
        header_value(&request, "X-Signature-Timestamp").map(str::to_owned),
    ) else {
        return request.respond(Response::empty(401));
    };
    if request
        .body_length()
        .is_some_and(|size| size > MAX_BODY_BYTES)
    {
        return request.respond(Response::empty(413));
    }
    let mut body = Vec::new();
    if request
        .as_reader()
        .take((MAX_BODY_BYTES + 1) as u64)
        .read_to_end(&mut body)
        .is_err()
    {
        return request.respond(Response::empty(400));
    }
    if body.len() > MAX_BODY_BYTES {
        return request.respond(Response::empty(413));
    }
    let (callback, token) = match dispatcher.dispatch_with_token(&signature, &timestamp, &body) {
        Ok(verified) => verified,
        Err(error) => return request.respond(Response::empty(error.http_status())),
    };
    let Some(token) = token else {
        return respond_json(request, &callback);
    };

    let now = Instant::now();
    deliveries.retain(|_, expires| *expires > now);
    let id = token.interaction_id();
    if deliveries.contains_key(&id) {
        return respond_json(request, &callback);
    }
    if deliveries.len() >= MAX_DELIVERIES {
        return request.respond(Response::empty(503));
    }
    let expires = now + token.expires_in();
    let (acknowledge, acknowledged) = channel();
    let job = Job {
        token,
        callback: callback.clone(),
        acknowledged,
    };
    if work.try_send(job).is_err() {
        return request.respond(Response::empty(503));
    }
    respond_json(request, &callback)?;
    deliveries.insert(id, expires);
    acknowledge
        .send(())
        .map_err(|_| io::Error::other("webhook worker exited unexpectedly"))
}

fn header_value<'a>(request: &'a Request, name: &'static str) -> Option<&'a str> {
    let mut headers = request
        .headers()
        .iter()
        .filter(|header| header.field.equiv(name));
    let value = headers.next()?.value.as_str();
    headers.next().is_none().then_some(value)
}

fn respond_json(request: Request, callback: &InteractionResponse) -> io::Result<()> {
    let body = serde_json::to_vec(callback).map_err(io::Error::other)?;
    let content_type = Header::from_bytes("Content-Type", "application/json")
        .map_err(|_| io::Error::other("invalid callback Content-Type"))?;
    request.respond(Response::from_data(body).with_header(content_type))
}

#[cfg(test)]
mod tests {
    use std::{
        fmt::Write as _,
        io::Write as _,
        net::{SocketAddr, TcpStream},
        time::{Duration, SystemTime, UNIX_EPOCH},
    };

    use ed25519_compact::{KeyPair, Seed};
    use serde_json::{Value, json};
    use talos::{ApplicationId, InteractionPublicKey};

    use super::*;

    #[test]
    fn loopback_verifies_ping_and_queues_a_deferred_delivery_once() {
        let keys = KeyPair::from_seed(Seed::new([31; 32]));
        let application = Application::new(ApplicationId::new(42).unwrap())
            .with_interaction_public_key(InteractionPublicKey::from_bytes(*keys.pk));
        let dispatcher = dispatcher(&application, CommandId::new(21).unwrap()).unwrap();
        let server = Server::http("127.0.0.1:0").unwrap();
        let address = server.server_addr().to_ip().unwrap();
        let (work, jobs) = sync_channel(4);
        let mut deliveries = HashMap::new();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let timestamp = now.as_secs().to_string();
        let ping = r#"{"type":1,"application_id":"42"}"#;
        let id = ((u64::try_from(now.as_millis()).unwrap() - 1_420_070_400_000) << 22).to_string();
        let command = json!({
            "type": 2,
            "application_id": "42",
            "id": id,
            "token": "fixture-only",
            "data": {"id": "21", "type": 1, "name": COMMAND_NAME},
        })
        .to_string();
        let ping_signature = sign(&keys, &timestamp, ping);
        let command_signature = sign(&keys, &timestamp, &command);

        for (body, signature, extra, status, expected) in [
            (
                ping,
                ping_signature.as_str(),
                "",
                200,
                Some(json!({"type":1})),
            ),
            (ping, command_signature.as_str(), "", 401, None),
            (
                ping,
                ping_signature.as_str(),
                "x-signature-ed25519: ignored\r\n",
                401,
                None,
            ),
            (
                command.as_str(),
                command_signature.as_str(),
                "",
                200,
                Some(json!({"type":5,"data":{"flags":64}})),
            ),
            (
                command.as_str(),
                command_signature.as_str(),
                "",
                200,
                Some(json!({"type":5,"data":{"flags":64}})),
            ),
        ] {
            let mut stream = request(address, body, signature, &timestamp, extra);
            let request = server
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            handle(request, &dispatcher, &work, &mut deliveries).unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
            let (headers, payload) = response.split_once("\r\n\r\n").unwrap();
            assert!(headers.starts_with(&format!("HTTP/1.1 {status} ")));
            if let Some(expected) = expected {
                assert_eq!(serde_json::from_str::<Value>(payload).unwrap(), expected);
            }
        }
        let job = jobs.try_recv().unwrap();
        assert_eq!(job.token.interaction_id().to_string(), id);
        assert_eq!(job.acknowledged.try_recv(), Ok(()));
        assert!(jobs.try_recv().is_err());
    }

    fn request(
        address: SocketAddr,
        body: &str,
        signature: &str,
        timestamp: &str,
        extra: &str,
    ) -> TcpStream {
        let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(5)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write!(
            stream,
            "POST /interactions HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\
             Content-Length: {}\r\nX-Signature-Ed25519: {signature}\r\n\
             X-Signature-Timestamp: {timestamp}\r\n{extra}\r\n{body}",
            body.len()
        )
        .unwrap();
        stream
    }

    fn sign(keys: &KeyPair, timestamp: &str, body: &str) -> String {
        let signature = keys.sk.sign(format!("{timestamp}{body}"), None);
        signature.iter().fold(String::new(), |mut encoded, byte| {
            write!(&mut encoded, "{byte:02x}").unwrap();
            encoded
        })
    }
}
