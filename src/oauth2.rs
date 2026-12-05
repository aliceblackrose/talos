//! Discord authorization code grants with S256 PKCE.

use std::{
    fmt,
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use ureq::http::{HeaderValue, Response, header};
use url::{Host, Url};

use crate::{
    API_VERSION, Application, ApplicationId,
    installation::{AUTHORIZE_URL, InstallationContext},
    rest::{RestError, User, decode_body, discord_agent, request_error},
};

#[cfg(test)]
mod tests;

const ISSUER: &str = "https://discord.com";
const STATE_TTL: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthScope {
    Identify,
    Guilds,
    ApplicationCommands,
}

impl OAuthScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Identify => "identify",
            Self::Guilds => "guilds",
            Self::ApplicationCommands => "applications.commands",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OAuthRejection {
    InvalidClient,
    InvalidGrant,
    InvalidScope,
    AccessDenied,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OAuthError {
    InvalidCredentials,
    InvalidRedirect,
    InvalidScopes,
    Randomness,
    InvalidCallback,
    ExpiredAuthorization,
    ApplicationMismatch,
    ExpiredAccessToken,
    MissingScope,
    InvalidResponse,
    Http {
        status: u16,
        rejection: Option<OAuthRejection>,
    },
    Rest(RestError),
}

impl fmt::Display for OAuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidCredentials => f.write_str("invalid Discord OAuth credential syntax"),
            Self::InvalidRedirect => f.write_str("invalid Discord OAuth redirect URI"),
            Self::InvalidScopes => f.write_str("invalid Discord OAuth scope selection"),
            Self::Randomness => f.write_str("could not generate OAuth state and PKCE material"),
            Self::InvalidCallback => f.write_str("invalid Discord OAuth callback"),
            Self::ExpiredAuthorization => {
                f.write_str("Discord OAuth authorization attempt expired")
            }
            Self::ApplicationMismatch => {
                f.write_str("Discord OAuth state or tokens belong to a different application")
            }
            Self::ExpiredAccessToken => f.write_str("the Discord OAuth access token expired"),
            Self::MissingScope => {
                f.write_str("the Discord OAuth access token lacks the required scope")
            }
            Self::InvalidResponse => f.write_str("invalid Discord OAuth response"),
            Self::Http {
                status,
                rejection: Some(rejection),
            } => {
                write!(f, "Discord OAuth returned HTTP {status} ({rejection:?})")
            }
            Self::Http {
                status,
                rejection: None,
            } => write!(f, "Discord OAuth returned HTTP {status}"),
            Self::Rest(error) => write!(f, "Discord OAuth transport failed: {error}"),
        }
    }
}

impl std::error::Error for OAuthError {}

impl From<RestError> for OAuthError {
    fn from(error: RestError) -> Self {
        Self::Rest(error)
    }
}

/// Client secret for a Discord application configured as confidential.
pub struct OAuthClientSecret(String);

impl OAuthClientSecret {
    pub fn new(value: String) -> Result<Self, OAuthError> {
        if !valid_credential(&value) {
            return Err(OAuthError::InvalidCredentials);
        }
        Ok(Self(value))
    }
}

impl fmt::Debug for OAuthClientSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OAuthClientSecret([REDACTED])")
    }
}

pub enum OAuthClientAuthentication {
    Public,
    Confidential(OAuthClientSecret),
}

/// One pending browser authorization. Store it server-side in the initiating
/// user's session and consume it on callback. The PKCE verifier is private.
pub struct PendingAuthorization {
    application_id: ApplicationId,
    redirect_uri: String,
    scopes: Vec<OAuthScope>,
    state: String,
    verifier: String,
    issued: Instant,
}

/// Tokens issued by Discord to the application's authorization grant.
pub struct OAuthTokens {
    application_id: ApplicationId,
    access: String,
    refresh: String,
    scopes: Vec<OAuthScope>,
    expires_in: Duration,
    issued: Instant,
}

impl OAuthTokens {
    pub fn scopes(&self) -> &[OAuthScope] {
        &self.scopes
    }

    pub fn expires_in(&self) -> Duration {
        self.expires_in.saturating_sub(self.issued.elapsed())
    }

    /// Returns the secret access token for an authorized operation. Keep it out of logs.
    pub fn expose_access_token(&self) -> &str {
        &self.access
    }

    /// Returns the secret refresh token for protected storage. Keep it out of logs.
    pub fn expose_refresh_token(&self) -> &str {
        &self.refresh
    }
}

impl fmt::Debug for OAuthTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthTokens")
            .field("application_id", &self.application_id)
            .field("scopes", &self.scopes)
            .field("expires_in", &self.expires_in())
            .finish_non_exhaustive()
    }
}

/// Synchronous OAuth2 client bound to one Discord application.
pub struct OAuthClient {
    application_id: ApplicationId,
    authentication: OAuthClientAuthentication,
    base: String,
    agent: ureq::Agent,
}

impl OAuthClient {
    pub fn new(application: &Application, authentication: OAuthClientAuthentication) -> Self {
        Self::with_base(
            application,
            authentication,
            format!("{ISSUER}/api/v{API_VERSION}"),
        )
    }

    fn with_base(
        application: &Application,
        authentication: OAuthClientAuthentication,
        base: String,
    ) -> Self {
        Self {
            application_id: application.id(),
            authentication,
            base,
            agent: discord_agent(),
        }
    }

    /// Creates a browser redirect and its matching pending authorization.
    ///
    /// Use the redirect URI registered for the application. Only HTTPS and
    /// loopback HTTP redirect URIs are accepted. Keep the generated URL out of logs.
    pub fn authorize(
        &self,
        redirect_uri: &str,
        scopes: &[OAuthScope],
        installation: Option<InstallationContext>,
    ) -> Result<(Url, PendingAuthorization), OAuthError> {
        validate_redirect(redirect_uri)?;
        if scopes.is_empty()
            || !valid_scopes(scopes)
            || (installation.is_some() && !scopes.contains(&OAuthScope::ApplicationCommands))
        {
            return Err(OAuthError::InvalidScopes);
        }

        let mut random = [0; 64];
        getrandom::fill(&mut random).map_err(|_| OAuthError::Randomness)?;
        let state = URL_SAFE_NO_PAD.encode(&random[..32]);
        let verifier = URL_SAFE_NO_PAD.encode(&random[32..]);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let scope = scopes
            .iter()
            .map(|scope| scope.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let mut url = Url::parse(AUTHORIZE_URL).map_err(|_| OAuthError::InvalidResponse)?;
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("response_type", "code")
                .append_pair("client_id", &self.application_id.to_string())
                .append_pair("scope", &scope)
                .append_pair("redirect_uri", redirect_uri)
                .append_pair("state", &state)
                .append_pair("code_challenge", &challenge)
                .append_pair("code_challenge_method", "S256");
            if let Some(installation) = installation {
                query.append_pair("integration_type", &(installation as u8).to_string());
            }
        }
        Ok((
            url,
            PendingAuthorization {
                application_id: self.application_id,
                redirect_uri: redirect_uri.to_owned(),
                scopes: scopes.to_vec(),
                state,
                verifier,
                issued: Instant::now(),
            },
        ))
    }

    /// Exchanges a callback after checking the single `code`, `state`, and
    /// `iss` values extracted by the HTTP adapter. Each pending request can be
    /// consumed only once.
    pub fn exchange(
        &self,
        pending: PendingAuthorization,
        code: &str,
        state: &str,
        issuer: &str,
    ) -> Result<OAuthTokens, OAuthError> {
        if pending.application_id != self.application_id {
            return Err(OAuthError::ApplicationMismatch);
        }
        if pending.issued.elapsed() >= STATE_TTL {
            return Err(OAuthError::ExpiredAuthorization);
        }
        if issuer != ISSUER || state != pending.state || !valid_credential(code) {
            return Err(OAuthError::InvalidCallback);
        }
        let form = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", pending.redirect_uri.as_str()),
            ("code_verifier", pending.verifier.as_str()),
        ];
        self.request_tokens(&form, &pending.scopes)
    }

    /// Returns the current grant after refreshing it. Persist the replacement
    /// tokens together and serialize refreshes for the same grant.
    pub fn refresh(&self, tokens: &OAuthTokens) -> Result<OAuthTokens, OAuthError> {
        self.refresh_saved(tokens.application_id, &tokens.refresh, &tokens.scopes)
    }

    /// Refreshes a grant restored from protected storage. Pass the original
    /// application ID and saved granted scopes alongside the refresh token.
    pub fn refresh_saved(
        &self,
        application_id: ApplicationId,
        refresh_token: &str,
        granted_scopes: &[OAuthScope],
    ) -> Result<OAuthTokens, OAuthError> {
        if application_id != self.application_id {
            return Err(OAuthError::ApplicationMismatch);
        }
        if !valid_credential(refresh_token) {
            return Err(OAuthError::InvalidCredentials);
        }
        if granted_scopes.is_empty() || !valid_scopes(granted_scopes) {
            return Err(OAuthError::InvalidScopes);
        }
        self.request_tokens(
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token),
            ],
            granted_scopes,
        )
    }

    /// Gets the account identified by a live token with the `identify` scope.
    pub fn current_user(&self, tokens: &OAuthTokens) -> Result<User, OAuthError> {
        self.check_application(tokens)?;
        if tokens.expires_in().is_zero() {
            return Err(OAuthError::ExpiredAccessToken);
        }
        if !tokens.scopes.contains(&OAuthScope::Identify) {
            return Err(OAuthError::MissingScope);
        }
        let mut authorization = HeaderValue::try_from(format!("Bearer {}", tokens.access))
            .map_err(|_| OAuthError::InvalidCredentials)?;
        authorization.set_sensitive(true);
        let response = self
            .agent
            .get(format!("{}/users/@me", self.base))
            .header(header::AUTHORIZATION, authorization)
            .call()
            .map_err(request_error)?;
        decode_response(response)
    }

    fn check_application(&self, tokens: &OAuthTokens) -> Result<(), OAuthError> {
        if tokens.application_id != self.application_id {
            return Err(OAuthError::ApplicationMismatch);
        }
        Ok(())
    }

    fn request_tokens(
        &self,
        fields: &[(&str, &str)],
        requested: &[OAuthScope],
    ) -> Result<OAuthTokens, OAuthError> {
        let issued = Instant::now();
        let client_id = self.application_id.to_string();
        let mut form = fields.to_vec();
        form.push(("client_id", &client_id));
        if let OAuthClientAuthentication::Confidential(secret) = &self.authentication {
            form.push(("client_secret", &secret.0));
        }
        let response = self
            .agent
            .post(format!("{}/oauth2/token", self.base))
            .send_form(form)
            .map_err(request_error)?;
        let tokens: TokenResponse = decode_response(response)?;
        if !tokens.token_type.eq_ignore_ascii_case("bearer")
            || tokens.expires_in == 0
            || !valid_credential(&tokens.access_token)
            || !valid_credential(&tokens.refresh_token)
        {
            return Err(OAuthError::InvalidResponse);
        }
        let scopes = match tokens.scope {
            Some(granted) => parse_granted_scopes(&granted, requested)?,
            // OAuth2 omits scope when it matches the requested or refreshed grant.
            None => requested.to_vec(),
        };
        Ok(OAuthTokens {
            application_id: self.application_id,
            access: tokens.access_token,
            refresh: tokens.refresh_token,
            scopes,
            expires_in: Duration::from_secs(tokens.expires_in),
            issued,
        })
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: String,
    token_type: String,
    expires_in: u64,
    #[serde(default, deserialize_with = "present_scope")]
    scope: Option<String>,
}

fn present_scope<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

fn parse_granted_scopes(
    granted: &str,
    requested: &[OAuthScope],
) -> Result<Vec<OAuthScope>, OAuthError> {
    let mut scopes = Vec::with_capacity(requested.len());
    for granted in granted.split_ascii_whitespace() {
        let scope = requested
            .iter()
            .copied()
            .find(|scope| scope.as_str() == granted)
            .filter(|scope| !scopes.contains(scope))
            .ok_or(OAuthError::InvalidResponse)?;
        scopes.push(scope);
    }
    if scopes.is_empty() {
        return Err(OAuthError::InvalidResponse);
    }
    Ok(scopes)
}

fn decode_response<T: serde::de::DeserializeOwned>(
    mut response: Response<ureq::Body>,
) -> Result<T, OAuthError> {
    #[derive(Deserialize)]
    struct ProviderError {
        error: String,
    }

    let status = response.status();
    if !status.is_success() {
        let rejection = decode_body::<ProviderError>(response.body_mut())
            .ok()
            .and_then(|body| match body.error.as_str() {
                "invalid_client" => Some(OAuthRejection::InvalidClient),
                "invalid_grant" => Some(OAuthRejection::InvalidGrant),
                "invalid_scope" => Some(OAuthRejection::InvalidScope),
                "access_denied" => Some(OAuthRejection::AccessDenied),
                _ => None,
            });
        return Err(OAuthError::Http {
            status: status.as_u16(),
            rejection,
        });
    }
    decode_body(response.body_mut()).map_err(Into::into)
}

fn valid_credential(value: &str) -> bool {
    !value.is_empty() && value.len() <= 4096 && value.bytes().all(|byte| byte.is_ascii_graphic())
}

fn valid_scopes(scopes: &[OAuthScope]) -> bool {
    scopes.len() <= 3
        && scopes
            .iter()
            .enumerate()
            .all(|(index, scope)| !scopes[..index].contains(scope))
}

fn validate_redirect(value: &str) -> Result<(), OAuthError> {
    if value.len() > 4096
        || value
            .bytes()
            .any(|byte| byte.is_ascii_control() || matches!(byte, b' ' | b'\\'))
        || value.split_once("://").is_none_or(|(_, authority)| {
            authority.is_empty() || authority.starts_with(['/', '?', '#'])
        })
    {
        return Err(OAuthError::InvalidRedirect);
    }
    let url = Url::parse(value).map_err(|_| OAuthError::InvalidRedirect)?;
    let loopback = match url.host() {
        Some(Host::Domain(host)) => host == "localhost",
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    };
    if !(url.scheme() == "https" || (url.scheme() == "http" && loopback))
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url
            .query_pairs()
            .any(|(key, _)| matches!(key.as_ref(), "code" | "state" | "iss" | "error"))
    {
        return Err(OAuthError::InvalidRedirect);
    }
    Ok(())
}
