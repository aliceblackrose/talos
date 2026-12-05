use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use serde::Deserialize;
use ureq::http::HeaderMap;

use super::{CommandOperation, RateLimitScope, RestError, Route};
#[cfg(feature = "interaction-webhooks")]
use crate::InteractionId;
use crate::{ChannelId, GuildId};

const MAX_ACTIVE_LIMITS: usize = 2048;
const MAX_BUCKET_LENGTH: usize = 128;
const MISSING_RESET_DELAY: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum RouteKind {
    Application,
    User,
    Channel,
    Guild,
    GuildResource(super::guilds::GuildRoute),
    Message,
    ListMessages,
    CreateMessage,
    UpdateMessage,
    DeleteMessage,
    Commands {
        guild: bool,
        operation: CommandRoute,
    },
    GatewayBot,
    #[cfg(feature = "interaction-webhooks")]
    Webhook(WebhookRoute),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum CommandRoute {
    List,
    Create,
    Get,
    Update,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Major {
    None,
    Channel(ChannelId),
    Guild(GuildId),
    #[cfg(feature = "interaction-webhooks")]
    Interaction(InteractionId),
}

#[cfg(feature = "interaction-webhooks")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum WebhookRoute {
    Create,
    Read(bool),
    Edit(bool),
    Delete(bool),
}

#[derive(Clone, Copy)]
pub(super) struct RateRoute(RouteKind, Major);

impl From<Route> for RateRoute {
    fn from(route: Route) -> Self {
        let (kind, major) = classify(route);
        Self(kind, major)
    }
}

#[cfg(feature = "interaction-webhooks")]
impl RateRoute {
    pub(super) const fn webhook(interaction: InteractionId, route: WebhookRoute) -> Self {
        Self(RouteKind::Webhook(route), Major::Interaction(interaction))
    }
}

fn classify(route: Route) -> (RouteKind, Major) {
    match route {
        Route::Application => (RouteKind::Application, Major::None),
        Route::User(_) => (RouteKind::User, Major::None),
        Route::Channel(id) => (RouteKind::Channel, Major::Channel(id)),
        Route::Guild(id) => (RouteKind::Guild, Major::Guild(id)),
        Route::GuildResource(id, operation) => (
            RouteKind::GuildResource(operation.route()),
            Major::Guild(id),
        ),
        Route::Message(id, _) => (RouteKind::Message, Major::Channel(id)),
        Route::ListMessages(id, _) => (RouteKind::ListMessages, Major::Channel(id)),
        Route::CreateMessage(id) => (RouteKind::CreateMessage, Major::Channel(id)),
        Route::UpdateMessage(id, _) => (RouteKind::UpdateMessage, Major::Channel(id)),
        Route::DeleteMessage(id, _) => (RouteKind::DeleteMessage, Major::Channel(id)),
        Route::Commands(_, scope, operation) => {
            let major = scope.guild_id().map_or(Major::None, Major::Guild);
            let operation = match operation {
                CommandOperation::List => CommandRoute::List,
                CommandOperation::Create => CommandRoute::Create,
                CommandOperation::Get(_) => CommandRoute::Get,
                CommandOperation::Update(_) => CommandRoute::Update,
                CommandOperation::Delete(_) => CommandRoute::Delete,
            };
            (
                RouteKind::Commands {
                    guild: scope.guild_id().is_some(),
                    operation,
                },
                major,
            )
        }
        Route::GatewayBot => (RouteKind::GatewayBot, Major::None),
    }
}

#[derive(PartialEq, Eq, Hash)]
enum LimitKey {
    Route(RouteKind),
    Bucket(String),
}

#[derive(Clone, Copy)]
struct Cooldown {
    started: Instant,
    duration: Duration,
    scope: RateLimitScope,
}

impl Cooldown {
    fn remaining(self, now: Instant) -> Duration {
        self.duration
            .saturating_sub(now.saturating_duration_since(self.started))
    }

    fn error(self, now: Instant) -> Option<RestError> {
        let retry_after = self.remaining(now);
        (!retry_after.is_zero()).then_some(RestError::RateLimited {
            scope: self.scope,
            retry_after,
        })
    }
}

#[derive(Default)]
pub(super) struct RateLimits {
    buckets: HashMap<RouteKind, String>,
    limits: HashMap<(LimitKey, Major), Cooldown>,
    global: Option<Cooldown>,
}

impl RateLimits {
    pub(super) fn check(
        &mut self,
        route: impl Into<RateRoute>,
        now: Instant,
    ) -> Result<(), RestError> {
        self.limits
            .retain(|_, cooldown| !cooldown.remaining(now).is_zero());
        if let Some(error) = self.global.and_then(|limit| limit.error(now)) {
            return Err(error);
        }
        let RateRoute(kind, major) = route.into();
        let route_limit = self.limits.get(&(LimitKey::Route(kind), major)).copied();
        let shared_limit = self.buckets.get(&kind).and_then(|bucket| {
            self.limits
                .get(&(LimitKey::Bucket(bucket.clone()), major))
                .copied()
        });
        match [route_limit, shared_limit]
            .into_iter()
            .flatten()
            .max_by_key(|cooldown| cooldown.remaining(now))
            .and_then(|cooldown| cooldown.error(now))
        {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    pub(super) fn observe(
        &mut self,
        route: impl Into<RateRoute>,
        headers: &HeaderMap,
        now: Instant,
    ) {
        let route = route.into();
        self.observe_bucket(route, headers);
        if header(headers, "x-ratelimit-remaining") == Some("0") {
            self.record(
                route,
                retry_header(headers, "x-ratelimit-reset-after").unwrap_or(MISSING_RESET_DELAY),
                RateLimitScope::Route,
                now,
            );
        }
    }

    pub(super) fn observe_rejection(
        &mut self,
        route: impl Into<RateRoute>,
        headers: &HeaderMap,
        body: Option<RateLimitBody>,
        now: Instant,
    ) -> RestError {
        let route = route.into();
        self.observe_bucket(route, headers);
        let header_scope = header(headers, "x-ratelimit-scope");
        let body = body.unwrap_or_default();
        let scope = if body.global
            || header(headers, "x-ratelimit-global") == Some("true")
            || header_scope == Some("global")
        {
            RateLimitScope::Global
        } else if header_scope == Some("shared") {
            RateLimitScope::Shared
        } else {
            RateLimitScope::Route
        };
        let retry_after = retry_header(headers, "retry-after")
            .max(body.retry_after.and_then(seconds))
            .or_else(|| retry_header(headers, "x-ratelimit-reset-after"))
            .unwrap_or(MISSING_RESET_DELAY);
        self.record(route, retry_after, scope, now);
        self.check(route, now)
            .err()
            .unwrap_or(RestError::RateLimited { scope, retry_after })
    }

    fn observe_bucket(&mut self, route: RateRoute, headers: &HeaderMap) {
        let RateRoute(kind, _) = route;
        if let Some(bucket) = header(headers, "x-ratelimit-bucket")
            .filter(|bucket| !bucket.is_empty() && bucket.len() <= MAX_BUCKET_LENGTH)
        {
            self.buckets.insert(kind, bucket.into());
        }
    }

    fn record(
        &mut self,
        route: RateRoute,
        duration: Duration,
        scope: RateLimitScope,
        now: Instant,
    ) {
        let cooldown = Cooldown {
            started: now,
            duration,
            scope,
        };
        if scope == RateLimitScope::Global {
            self.record_global(cooldown);
            return;
        }
        let RateRoute(kind, major) = route;
        let route_key = LimitKey::Route(kind);
        let bucket_key = self.buckets.get(&kind).cloned().map(LimitKey::Bucket);
        for key in [Some(route_key), bucket_key].into_iter().flatten() {
            let key = (key, major);
            if let Some(previous) = self.limits.get_mut(&key) {
                if previous.remaining(now) <= duration {
                    *previous = cooldown;
                }
            } else if self.limits.len() < MAX_ACTIVE_LIMITS {
                self.limits.insert(key, cooldown);
            } else {
                // Preserve active limits when the bounded table is full.
                self.record_global(cooldown);
            }
        }
    }

    fn record_global(&mut self, cooldown: Cooldown) {
        if self
            .global
            .is_none_or(|previous| previous.remaining(cooldown.started) <= cooldown.duration)
        {
            self.global = Some(cooldown);
        }
    }
}

#[derive(Default, Deserialize)]
pub(super) struct RateLimitBody {
    retry_after: Option<f64>,
    #[serde(default)]
    global: bool,
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

fn retry_header(headers: &HeaderMap, name: &str) -> Option<Duration> {
    seconds(header(headers, name)?.parse().ok()?)
}

fn seconds(seconds: f64) -> Option<Duration> {
    Duration::try_from_secs_f64(seconds).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MessageId;

    #[test]
    fn a_rejection_uses_retry_after_even_if_the_bucket_omits_reset_timing() {
        let mut limits = RateLimits::default();
        let now = Instant::now();
        let channel = ChannelId::new(42).unwrap();
        let read = Route::Channel(channel);
        let write = Route::CreateMessage(channel);
        let mut headers = HeaderMap::new();
        headers.insert("x-ratelimit-bucket", "same".parse().unwrap());
        limits.observe(read, &headers, now);
        headers.insert("x-ratelimit-remaining", "0".parse().unwrap());
        headers.insert("x-ratelimit-scope", "shared".parse().unwrap());
        headers.insert("retry-after", "0.25".parse().unwrap());
        let error = RestError::RateLimited {
            scope: RateLimitScope::Shared,
            retry_after: Duration::from_millis(250),
        };
        assert_eq!(limits.observe_rejection(write, &headers, None, now), error);
        assert_eq!(limits.check(read, now), Err(error));
        assert_eq!(
            limits.check(write, now + Duration::from_millis(250)),
            Ok(())
        );
    }

    #[test]
    fn shared_buckets_are_scoped_to_their_major_resource() {
        let mut limits = RateLimits::default();
        let now = Instant::now();
        let a = ChannelId::new(42).unwrap();
        let b = ChannelId::new(43).unwrap();
        let message = MessageId::new(71).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-ratelimit-bucket", "same".parse().unwrap());
        limits.observe(Route::Message(b, message), &headers, now);
        headers.insert("x-ratelimit-remaining", "0".parse().unwrap());
        headers.insert("x-ratelimit-reset-after", "0.25".parse().unwrap());
        limits.observe(Route::Channel(a), &headers, now);
        assert_eq!(
            limits.check(Route::Message(a, message), now),
            Err(RestError::RateLimited {
                scope: RateLimitScope::Route,
                retry_after: Duration::from_millis(250)
            })
        );
        assert_eq!(limits.check(Route::Message(b, message), now), Ok(()));
        assert_eq!(
            limits.check(Route::Message(a, message), now + Duration::from_millis(250)),
            Ok(())
        );
    }

    #[test]
    fn rejects_unusable_delay_values_and_applies_bounded_fallback() {
        let mut limits = RateLimits::default();
        let now = Instant::now();
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", "NaN".parse().unwrap());
        headers.insert("x-ratelimit-scope", "shared".parse().unwrap());
        let error = limits.observe_rejection(Route::Application, &headers, None, now);
        assert_eq!(
            error,
            RestError::RateLimited {
                scope: RateLimitScope::Shared,
                retry_after: MISSING_RESET_DELAY,
            }
        );
        assert_eq!(limits.check(Route::GatewayBot, now), Ok(()));
    }
}
