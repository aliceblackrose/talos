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
    let (code, issuer) = receive_callback(&server, &expected_state)?;
    let original = client.exchange(pending, &code, &expected_state, &issuer)?;
    let original_user = client.current_user(&original)?;
    let refreshed = client.refresh(&original)?;
    let refreshed_user = client.current_user(&refreshed)?;
    if refreshed_user.id != original_user.id {
        return Err(io::Error::other("refreshed OAuth grant belongs to another user").into());
    }
    println!("Verified authorization, profile access, and token refresh.");
    Ok(())
}

enum Callback {
    Grant { code: String, issuer: String },
    Denied,
}

fn receive_callback(server: &Server, expected_state: &str) -> io::Result<(String, String)> {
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
                return match callback {
                    Callback::Grant { code, issuer } => Ok((code, issuer)),
                    Callback::Denied => Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Discord did not grant OAuth authorization",
                    )),
                };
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
    let (mut code, mut state, mut issuer, mut error) = (None, None, None, None);
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        let field = match key.as_ref() {
            "code" => &mut code,
            "state" => &mut state,
            "iss" => &mut issuer,
            "error" => &mut error,
            _ => continue,
        };
        if field.replace(value.into_owned()).is_some() {
            return None;
        }
    }
    if state.as_deref() != Some(expected_state) {
        return None;
    }
    let issuer = issuer?;
    match (code, error) {
        (Some(code), None) => Some(Callback::Grant { code, issuer }),
        (None, Some(error)) if !error.is_empty() && issuer == "https://discord.com" => {
            Some(Callback::Denied)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_the_expected_state_and_unique_callback_fields() {
        let valid = "/callback?code=fixture-code&state=fixture-state&iss=https%3A%2F%2Fdiscord.com";
        assert!(matches!(parse_callback(valid, "fixture-state"),
            Some(Callback::Grant { code, issuer }) if code == "fixture-code" && issuer == "https://discord.com"
        ));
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

    #[test]
    fn stops_on_denial_from_the_expected_authorization_session() {
        let denied =
            "/callback?state=fixture-state&iss=https%3A%2F%2Fdiscord.com&error=access_denied";
        assert!(matches!(
            parse_callback(denied, "fixture-state"),
            Some(Callback::Denied)
        ));
        assert!(parse_callback(denied, "wrong-state").is_none());
        assert!(
            parse_callback(
                &denied.replace("discord.com", "example.invalid"),
                "fixture-state"
            )
            .is_none()
        );
    }
}
