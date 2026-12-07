use std::{
    collections::{HashMap, hash_map::Entry},
    sync::Arc,
    time::{Duration, Instant},
};

use serde::Deserialize;
use ureq::http::{HeaderMap, HeaderName, header::RETRY_AFTER};

use super::{CommandOperation, RateLimitScope, RestError, Route};
#[cfg(feature = "interaction-webhooks")]
use crate::InteractionId;
use crate::{ChannelId, GuildId};

const MAX_ACTIVE_LIMITS: usize = 2048;
const MAX_BUCKET_LENGTH: usize = 128;
const MISSING_RESET_DELAY: Duration = Duration::from_secs(60);
const BUCKET: HeaderName = HeaderName::from_static("x-ratelimit-bucket");
const GLOBAL: HeaderName = HeaderName::from_static("x-ratelimit-global");
const REMAINING: HeaderName = HeaderName::from_static("x-ratelimit-remaining");
const RESET_AFTER: HeaderName = HeaderName::from_static("x-ratelimit-reset-after");
const SCOPE: HeaderName = HeaderName::from_static("x-ratelimit-scope");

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
    Bucket(Arc<str>),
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
    buckets: HashMap<RouteKind, Arc<str>>,
    limits: HashMap<(LimitKey, Major), Cooldown>,
    global: Option<Cooldown>,
}

impl RateLimits {
    pub(super) fn check(&self, route: impl Into<RateRoute>, now: Instant) -> Result<(), RestError> {
        if let Some(error) = self.global.and_then(|limit| limit.error(now)) {
            return Err(error);
        }
        if self.limits.is_empty() {
            return Ok(());
        }
        let RateRoute(kind, major) = route.into();
        let route_limit = self.limits.get(&(LimitKey::Route(kind), major)).copied();
        let shared_limit = self.buckets.get(&kind).and_then(|bucket| {
            self.limits
                .get(&(LimitKey::Bucket(Arc::clone(bucket)), major))
                .copied()
        });
        match [route_limit, shared_limit]
            .into_iter()
            .flatten()
            .map(|cooldown| (cooldown.scope, cooldown.remaining(now)))
            .max_by_key(|&(_, remaining)| remaining)
        {
            Some((scope, retry_after)) if !retry_after.is_zero() => {
                Err(RestError::RateLimited { scope, retry_after })
            }
            _ => Ok(()),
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
        if header(headers, &REMAINING) == Some("0") {
            self.record(
                route,
                retry_header(headers, &RESET_AFTER).unwrap_or(MISSING_RESET_DELAY),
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
        let header_scope = header(headers, &SCOPE);
        let body = body.unwrap_or_default();
        let scope = if body.global
            || header(headers, &GLOBAL) == Some("true")
            || header_scope == Some("global")
        {
            RateLimitScope::Global
        } else if header_scope == Some("shared") {
            RateLimitScope::Shared
        } else {
            RateLimitScope::Route
        };
        let retry_after = retry_header(headers, &RETRY_AFTER)
            .max(body.retry_after.and_then(seconds))
            .or_else(|| retry_header(headers, &RESET_AFTER))
            .unwrap_or(MISSING_RESET_DELAY);
        self.record(route, retry_after, scope, now);
        self.check(route, now)
            .err()
            .unwrap_or(RestError::RateLimited { scope, retry_after })
    }

    fn observe_bucket(&mut self, route: RateRoute, headers: &HeaderMap) {
        let RateRoute(kind, _) = route;
        if let Some(bucket) = header(headers, &BUCKET)
            .filter(|bucket| !bucket.is_empty() && bucket.len() <= MAX_BUCKET_LENGTH)
        {
            if self
                .buckets
                .get(&kind)
                .is_none_or(|known| known.as_ref() != bucket)
            {
                self.buckets.insert(kind, Arc::from(bucket));
            }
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
        // Lookups already ignore expired cooldowns. Sweep only when inserting
        // could hit the table's capacity so unrelated requests stay constant-time.
        if self.limits.len() >= MAX_ACTIVE_LIMITS {
            self.limits
                .retain(|_, entry| !entry.remaining(now).is_zero());
        }
        let RateRoute(kind, major) = route;
        let route_key = LimitKey::Route(kind);
        let bucket_key = self.buckets.get(&kind).cloned().map(LimitKey::Bucket);
        for key in [Some(route_key), bucket_key].into_iter().flatten() {
            let has_room = self.limits.len() < MAX_ACTIVE_LIMITS;
            match self.limits.entry((key, major)) {
                Entry::Occupied(mut entry) => {
                    if entry.get().remaining(now) <= duration {
                        entry.insert(cooldown);
                    }
                }
                Entry::Vacant(entry) if has_room => {
                    entry.insert(cooldown);
                }
                // Preserve active limits when the bounded table is full.
                Entry::Vacant(_) => self.record_global(cooldown),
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

fn header<'a>(headers: &'a HeaderMap, name: &HeaderName) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

fn retry_header(headers: &HeaderMap, name: &HeaderName) -> Option<Duration> {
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
    #[ignore = "manual release benchmark"]
    fn perf_rest_rate_limits() {
        use std::hint::black_box;

        let now = Instant::now();
        let route = Route::Channel(ChannelId::new(10_000).unwrap());
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-ratelimit-bucket",
            "fixture-channel-resource-bucket".parse().unwrap(),
        );
        let mut exhausted = headers.clone();
        exhausted.insert("x-ratelimit-remaining", "0".parse().unwrap());
        exhausted.insert("x-ratelimit-reset-after", "60".parse().unwrap());
        for channels in [0_u64, 32, 512] {
            let mut limits = RateLimits::default();
            limits.observe(route, &headers, now);
            for channel in 1..=channels {
                limits.observe(
                    Route::Channel(ChannelId::new(channel).unwrap()),
                    &exhausted,
                    now,
                );
            }
            let name = format!("rest/observe-and-check/{}-cooldowns", channels * 2);
            crate::benchmarks::measure(&name, 256, || {
                for _ in 0..256 {
                    let route = black_box(route);
                    limits.observe(route, black_box(&headers), black_box(now));
                    limits.check(route, black_box(now)).unwrap();
                }
            });
        }

        // Record one new short cooldown per request. After warmup, roughly
        // 32 channels are cooling down at once and expired entries accumulate.
        exhausted.insert("x-ratelimit-reset-after", "0.032".parse().unwrap());
        let mut limits = RateLimits::default();
        let mut channel = 1;
        let mut tick = now;
        crate::benchmarks::measure("rest/short-cooldown-churn", 256, || {
            for _ in 0..256 {
                let route = Route::Channel(ChannelId::new(channel).unwrap());
                limits.check(black_box(route), black_box(tick)).unwrap();
                limits.observe(black_box(route), black_box(&exhausted), black_box(tick));
                channel += 1;
                tick += Duration::from_millis(1);
            }
        });
    }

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
    fn cooldown_capacity_reclaims_expired_entries_and_preserves_active_limits() {
        let mut limits = RateLimits::default();
        let now = Instant::now();
        let expired = Route::Channel(ChannelId::new(1).unwrap());
        let added = Route::Channel(ChannelId::new((MAX_ACTIVE_LIMITS + 1) as u64).unwrap());
        limits.record(
            expired.into(),
            Duration::from_secs(1),
            RateLimitScope::Route,
            now,
        );
        for id in 2..=MAX_ACTIVE_LIMITS as u64 {
            let route = Route::Channel(ChannelId::new(id).unwrap());
            limits.record(
                route.into(),
                Duration::from_secs(10),
                RateLimitScope::Route,
                now,
            );
        }

        let later = now + Duration::from_secs(1);
        assert_eq!(limits.check(expired, later), Ok(()));
        limits.record(
            added.into(),
            Duration::from_secs(10),
            RateLimitScope::Route,
            later,
        );
        assert_eq!(limits.check(expired, later), Ok(()));
        assert_eq!(
            limits.check(added, later),
            Err(RestError::RateLimited {
                scope: RateLimitScope::Route,
                retry_after: Duration::from_secs(10),
            })
        );

        limits.record(
            expired.into(),
            Duration::from_secs(2),
            RateLimitScope::Route,
            later,
        );
        assert_eq!(
            limits.check(Route::Application, later),
            Err(RestError::RateLimited {
                scope: RateLimitScope::Route,
                retry_after: Duration::from_secs(2),
            })
        );
        let after_fallback = later + Duration::from_secs(2);
        assert_eq!(limits.check(Route::Application, after_fallback), Ok(()));
        assert_eq!(
            limits.check(added, after_fallback),
            Err(RestError::RateLimited {
                scope: RateLimitScope::Route,
                retry_after: Duration::from_secs(8),
            })
        );
        assert_eq!(limits.limits.len(), MAX_ACTIVE_LIMITS);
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
