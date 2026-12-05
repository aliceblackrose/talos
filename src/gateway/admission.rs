use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use crate::{GuildId, rest::SessionStartLimit};

use super::GatewayError;

const IDENTIFY_INTERVAL: Duration = Duration::from_secs(5);
const IDLE_DISCOVERY_LIFETIME: Duration = Duration::from_secs(60);
// Reserve through the write deadline even if the socket handoff is cancelled.
const IDENTIFY_RESERVATION: Duration = IDENTIFY_INTERVAL.saturating_add(super::WRITE_TIMEOUT);

/// A shard index and the common shard count for a Gateway deployment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shard {
    index: u32,
    total: u32,
}

impl Shard {
    pub fn new(index: u32, total: u32) -> Result<Self, GatewayError> {
        if index >= total {
            return Err(GatewayError::InvalidShard);
        }
        Ok(Self { index, total })
    }

    pub const fn index(self) -> u32 {
        self.index
    }

    pub const fn total(self) -> u32 {
        self.total
    }

    pub const fn contains_guild(self, guild: GuildId) -> bool {
        (guild.get() >> 22) % (self.total as u64) == self.index as u64
    }

    pub(super) const fn single() -> Self {
        Self { index: 0, total: 1 }
    }

    pub(super) const fn wire(self) -> [u32; 2] {
        [self.index, self.total]
    }
}

#[derive(Default)]
pub(crate) struct IdentifyAdmission {
    window: Option<Window>,
    bucket_ready: HashMap<u32, Instant>,
}

struct Window {
    shard_count: u32,
    max_concurrency: u32,
    remaining: u32,
    discovery_started: Instant,
    discovery_expires: Instant,
    reset: Option<Instant>,
}

pub(super) struct Reservation {
    bucket: u32,
    until: Instant,
}

impl IdentifyAdmission {
    pub(super) fn observe(
        &mut self,
        shard: Shard,
        limit: &SessionStartLimit,
        discovery_started: Instant,
        now: Instant,
    ) -> Result<(), GatewayError> {
        if limit.total == 0 || limit.remaining > limit.total || limit.max_concurrency == 0 {
            return Err(GatewayError::InvalidDiscovery);
        }
        let (lifetime, active) = match limit.reset_after {
            0 if limit.remaining == limit.total => (IDLE_DISCOVERY_LIFETIME, false),
            0 => return Err(GatewayError::InvalidDiscovery),
            milliseconds => (Duration::from_millis(milliseconds), true),
        };
        let expires = now
            .checked_add(lifetime)
            .ok_or(GatewayError::InvalidDiscovery)?;
        let reset = active.then_some(expires);
        let discovery_expires = if active {
            discovery_started
                .checked_add(lifetime)
                .ok_or(GatewayError::InvalidDiscovery)?
        } else {
            expires
        };
        self.bucket_ready.retain(|_, ready| *ready > now);
        if let Some(window) = self.window.as_mut() {
            if window.shard_count != shard.total {
                return Err(GatewayError::ShardCountConflict);
            }
            if window.max_concurrency != limit.max_concurrency && !self.bucket_ready.is_empty() {
                return Err(GatewayError::InvalidDiscovery);
            }
            if discovery_started < window.discovery_started
                || window
                    .reset
                    .is_some_and(|reset| discovery_started < reset && now >= reset)
            {
                return Err(GatewayError::IdentifyRequired);
            }
            if window.reset.is_none_or(|reset| now < reset) {
                // A discovery response can arrive before Discord counts a
                // locally reserved Identify. An idle observation can also
                // expire without any Discord quota reset taking place.
                window.remaining = window.remaining.min(limit.remaining);
                window.discovery_expires = match (window.reset, reset) {
                    (Some(_), Some(_)) => window.discovery_expires.min(discovery_expires),
                    (Some(_), None) => window.discovery_expires,
                    _ => discovery_expires,
                };
                // Keep the first upper bound for this window. A later request
                // can already see the next countdown within the gap between
                // the actual reset and our upper bound.
                window.reset = window.reset.or(reset);
                window.discovery_started = discovery_started;
                window.max_concurrency = limit.max_concurrency;
                return Ok(());
            }
        }
        self.window = Some(Window {
            shard_count: shard.total,
            max_concurrency: limit.max_concurrency,
            remaining: limit.remaining,
            discovery_started,
            discovery_expires,
            reset,
        });
        Ok(())
    }

    pub(super) fn reserve(
        &mut self,
        shard: Shard,
        now: Instant,
    ) -> Result<Reservation, GatewayError> {
        let window = self.window.as_mut().ok_or(GatewayError::IdentifyRequired)?;
        if now >= window.reset.unwrap_or(window.discovery_expires) {
            return Err(GatewayError::IdentifyRequired);
        }
        if window.shard_count != shard.total {
            return Err(GatewayError::ShardCountConflict);
        }
        if window.remaining == 0 {
            let reset = window.reset.ok_or(GatewayError::IdentifyRequired)?;
            return Err(GatewayError::SessionStartLimited {
                retry_after: reset - now,
            });
        }
        // A write that crosses the reset might consume the next window's quota.
        if let Some(reset) = window.reset {
            if window.discovery_expires.saturating_duration_since(now) <= super::WRITE_TIMEOUT {
                return Err(GatewayError::SessionStartLimited {
                    retry_after: reset - now,
                });
            }
        }
        let bucket = shard.index % window.max_concurrency;
        if let Some(ready) = self
            .bucket_ready
            .get(&bucket)
            .copied()
            .filter(|ready| *ready > now)
        {
            return Err(GatewayError::IdentifyRateLimited {
                retry_after: ready - now,
            });
        }
        let until = now + IDENTIFY_RESERVATION;
        self.bucket_ready.insert(bucket, until);
        window.remaining -= 1;
        Ok(Reservation { bucket, until })
    }

    pub(super) fn finish_write(&mut self, reservation: Reservation, now: Instant) {
        if let Some(ready) = self
            .bucket_ready
            .get_mut(&reservation.bucket)
            .filter(|ready| **ready == reservation.until)
        {
            *ready = now + IDENTIFY_INTERVAL;
        }
    }
}
