//! An interactive loopback check of Discord OAuth2 authorization and refresh.

use std::{
    env,
    error::Error,
    io::{self, IsTerminal},
    time::{Duration, Instant},
};

use talos::{
    Application,
    oauth2::{OAuthClient, OAuthClientAuthentication, OAuthClientSecret, OAuthScope},
};
use tiny_http::{Header, Method, Response, Server};

const LISTEN: &str = "127.0.0.1:8788";
const CALLBACK_PATH: &str = "/callback";
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);

fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    if !io::stderr().is_terminal() {
        return Err(
            io::Error::other("run the OAuth smoke check in an interactive terminal").into(),
        );
    }
    let application = Application::from_env()?;
    let authentication = match env::var_os("DISCORD_CLIENT_SECRET") {
        Some(secret) => OAuthClientAuthentication::Confidential(OAuthClientSecret::new(
            secret
                .into_string()
                .map_err(|_| io::Error::other("invalid Discord client secret encoding"))?,
        )?),
        None => OAuthClientAuthentication::Public,
    };
    let client = OAuthClient::new(&application, authentication);
    let server = Server::http(LISTEN)?;
    let redirect = format!("http://{LISTEN}{CALLBACK_PATH}");
    let (authorize, pending) = client.authorize(&redirect, &[OAuthScope::Identify], None)?;
    let expected_state = authorize
        .query_pairs()
        .find_map(|(key, value)| (key == "state").then_some(value))
        .ok_or_else(|| io::Error::other("authorization URL is missing its state"))?;
    eprintln!("Open this URL in a browser on the same machine.\n{authorize}");
    let callback = receive_callback(&server, &expected_state)?;
    let original = client.exchange(pending, &callback.code, &expected_state, &callback.issuer)?;
    let original_user = client.current_user(&original)?;
    let refreshed = client.refresh(&original)?;
    let refreshed_user = client.current_user(&refreshed)?;
    if refreshed_user.id != original_user.id {
        return Err(io::Error::other("refreshed OAuth grant belongs to another user").into());
    }
    println!("Verified authorization, profile access, and token refresh.");
    Ok(())
}

struct Callback {
    code: String,
    issuer: String,
}

fn receive_callback(server: &Server, expected_state: &str) -> io::Result<Callback> {
    let deadline = Instant::now() + CALLBACK_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "OAuth callback timed out",
            ));
        }
        let request = server
            .recv_timeout(remaining)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "OAuth callback timed out"))?;
        if request.method() == &Method::Get {
            if let Some(callback) = parse_callback(request.url(), expected_state) {
                let cache_control = Header::from_bytes("Cache-Control", "no-store")
                    .map_err(|_| io::Error::other("invalid cache control header"))?;
                let referrer_policy = Header::from_bytes("Referrer-Policy", "no-referrer")
                    .map_err(|_| io::Error::other("invalid referrer policy header"))?;
                request.respond(
                    Response::from_string(
                        "Callback received. Return to the terminal for the result.",
                    )
                    .with_header(cache_control)
                    .with_header(referrer_policy),
                )?;
                return Ok(callback);
            }
        }
        request.respond(Response::empty(400))?;
    }
}

fn parse_callback(target: &str, expected_state: &str) -> Option<Callback> {
    let (path, query) = target.split_once('?')?;
    if path != CALLBACK_PATH || query.len() > 8192 {
        return None;
    }
    let (mut code, mut state, mut issuer) = (None, None, None);
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        let field = match key.as_ref() {
            "code" => &mut code,
            "state" => &mut state,
            "iss" => &mut issuer,
            "error" => return None,
            _ => continue,
        };
        if field.replace(value.into_owned()).is_some() {
            return None;
        }
    }
    if state.as_deref() != Some(expected_state) {
        return None;
    }
    Some(Callback {
        code: code?,
        issuer: issuer?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_the_expected_state_and_unique_callback_fields() {
        let valid = "/callback?code=fixture-code&state=fixture-state&iss=https%3A%2F%2Fdiscord.com";
        let callback = parse_callback(valid, "fixture-state").unwrap();
        assert_eq!(callback.code, "fixture-code");
        assert_eq!(callback.issuer, "https://discord.com");
        assert!(parse_callback(valid, "other-state").is_none());
        assert!(parse_callback(&format!("{valid}&code=duplicate"), "fixture-state").is_none());
        assert!(parse_callback(&format!("{valid}&error=access_denied"), "fixture-state").is_none());
        assert!(
            parse_callback(
                "/callback?code=fixture-code&state=fixture-state",
                "fixture-state"
            )
            .is_none()
        );
    }
}
