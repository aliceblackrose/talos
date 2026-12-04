use async_net::TcpStream;
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::io::{AsyncReadExt, AsyncWriteExt};
use ureq::{Proxy, ProxyProtocol, http::Uri};

use super::{GatewayError, GatewayHost};

const MAX_RESPONSE_HEADER: usize = 8 * 1024;
const PROXY_VARIABLES: [&str; 6] = [
    "ALL_PROXY",
    "all_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
];

pub(super) fn from_environment(host: &GatewayHost) -> Result<Option<Proxy>, GatewayError> {
    let proxy = Proxy::try_from_env();
    let configured = PROXY_VARIABLES
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));
    select_proxy(host, proxy, configured)
}

fn select_proxy(
    host: &GatewayHost,
    proxy: Option<Proxy>,
    configured: bool,
) -> Result<Option<Proxy>, GatewayError> {
    let Some(proxy) = proxy else {
        return if configured {
            Err(GatewayError::ProxyConfiguration)
        } else {
            Ok(None)
        };
    };
    let target: Uri = format!("https://{}/", host.0)
        .parse()
        .map_err(|_| GatewayError::InvalidUrl)?;
    if proxy.is_no_proxy(&target) {
        return Ok(None);
    }
    if proxy.protocol() != ProxyProtocol::Http {
        return Err(GatewayError::ProxyConfiguration);
    }
    Ok(Some(proxy))
}

pub(super) async fn connect(host: &GatewayHost, proxy: &Proxy) -> Result<TcpStream, GatewayError> {
    let request = connect_request(host, proxy)?;
    let address = proxy.host();
    let address = address
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(address);
    let mut stream = TcpStream::connect((address, proxy.port()))
        .await
        .map_err(|_| GatewayError::Transport)?;
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|_| GatewayError::ProxyHandshake)?;
    stream
        .flush()
        .await
        .map_err(|_| GatewayError::ProxyHandshake)?;

    // Read precisely through the header terminator. The TLS client owns all
    // subsequent bytes on the tunnel.
    let mut response = Vec::with_capacity(512);
    while response.len() < MAX_RESPONSE_HEADER {
        let mut byte = [0];
        stream
            .read_exact(&mut byte)
            .await
            .map_err(|_| GatewayError::ProxyHandshake)?;
        response.push(byte[0]);
        if response.ends_with(b"\r\n\r\n") {
            check_response(&response)?;
            return Ok(stream);
        }
    }
    Err(GatewayError::ProxyHandshake)
}

fn connect_request(host: &GatewayHost, proxy: &Proxy) -> Result<String, GatewayError> {
    let authority = format!("{}:443", host.0);
    let mut request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let Some(username) = proxy.username() {
        let password = proxy.password().unwrap_or_default();
        if username.contains(':')
            || username.len() + password.len() > 4096
            || username
                .chars()
                .chain(password.chars())
                .any(char::is_control)
        {
            return Err(GatewayError::ProxyConfiguration);
        }
        request.push_str("Proxy-Authorization: Basic ");
        STANDARD.encode_string(format!("{username}:{password}"), &mut request);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    Ok(request)
}

fn check_response(bytes: &[u8]) -> Result<(), GatewayError> {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut response = httparse::Response::new(&mut headers);
    if !matches!(response.parse(bytes), Ok(httparse::Status::Complete(end)) if end == bytes.len()) {
        return Err(GatewayError::ProxyHandshake);
    }
    match response.code {
        Some(200..=299) => Ok(()),
        Some(status) => Err(GatewayError::ProxyRejected { status }),
        None => Err(GatewayError::ProxyHandshake),
    }
}

#[cfg(test)]
mod tests {
    use async_net::TcpListener;
    use futures_util::future::join;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::gateway::socket::before;

    fn host() -> GatewayHost {
        GatewayHost::parse("wss://gateway.discord.gg").unwrap()
    }

    #[test]
    fn proxy_precedence_honors_bypass_and_rejects_unsupported_or_invalid_settings() {
        let host = host();
        let proxy = Proxy::builder(ProxyProtocol::Http)
            .host("proxy.example.invalid")
            .no_proxy("gateway.discord.gg")
            .build()
            .unwrap();
        assert!(select_proxy(&host, Some(proxy), true).unwrap().is_none());
        assert!(select_proxy(&host, None, false).unwrap().is_none());
        assert!(matches!(
            select_proxy(&host, None, true),
            Err(GatewayError::ProxyConfiguration)
        ));
        let secure_proxy = Proxy::new("https://proxy.example.invalid").unwrap();
        assert!(matches!(
            select_proxy(&host, Some(secure_proxy), true),
            Err(GatewayError::ProxyConfiguration)
        ));
    }

    #[test]
    fn connect_uses_only_proxy_credentials_and_preserves_tunnel_bytes() {
        async_io::block_on(async {
            before(Instant::now() + Duration::from_secs(4), async {
                let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
                let proxy = Proxy::new(&format!(
                    "http://fixture:secret@{}", listener.local_addr().unwrap(),
                )).unwrap();
                let host = host();
                join(
                    async {
                        let mut client = connect(&host, &proxy).await.unwrap();
                        let mut received = [0; 3];
                        client.read_exact(&mut received).await.unwrap();
                        assert_eq!(&received, b"abc");
                    },
                    async {
                        let (mut server, _) = listener.accept().await.unwrap();
                        let expected = b"CONNECT gateway.discord.gg:443 HTTP/1.1\r\nHost: gateway.discord.gg:443\r\nProxy-Authorization: Basic Zml4dHVyZTpzZWNyZXQ=\r\n\r\n";
                        let mut request = vec![0; expected.len()];
                        server.read_exact(&mut request).await.unwrap();
                        assert_eq!(&request, expected);
                        server.write_all(b"HTTP/1.1 200 Connection established\r\n\r\nabc").await.unwrap();
                    },
                ).await;
            }).await.unwrap();
        });
    }

    #[test]
    fn proxy_rejections_and_malformed_responses_have_distinct_errors() {
        assert_eq!(
            check_response(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n"),
            Err(GatewayError::ProxyRejected { status: 407 }),
        );
        assert_eq!(
            check_response(b"HTTP/1.1 200 OK\r\ntruncated"),
            Err(GatewayError::ProxyHandshake),
        );
    }
}
