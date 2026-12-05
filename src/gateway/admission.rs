use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use crate::{GuildId, rest::SessionStartLimit};

use super::GatewayError;

const IDLE_DISCOVERY_LIFETIME: Duration = Duration::from_secs(60);
const IDENTIFY_INTERVAL: Duration = Duration::from_secs(5);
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
    reset: Instant,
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
        now: Instant,
    ) -> Result<(), GatewayError> {
        if limit.total == 0 || limit.remaining > limit.total || limit.max_concurrency == 0 {
            return Err(GatewayError::InvalidDiscovery);
        }
        let reset_after = match limit.reset_after {
            // A full quota can be reported before a reset countdown starts.
            // Let Identify proceed briefly, then require fresh discovery.
            0 if limit.remaining == limit.total => IDLE_DISCOVERY_LIFETIME,
            0 => return Err(GatewayError::InvalidDiscovery),
            milliseconds => Duration::from_millis(milliseconds),
        };
        let reset = now
            .checked_add(reset_after)
            .ok_or(GatewayError::InvalidDiscovery)?;
        self.bucket_ready.retain(|_, ready| *ready > now);
        if let Some(window) = self.window.as_mut() {
            if window.shard_count != shard.total {
                return Err(GatewayError::ShardCountConflict);
            }
            if window.max_concurrency != limit.max_concurrency && !self.bucket_ready.is_empty() {
                return Err(GatewayError::InvalidDiscovery);
            }
            if window.reset > now {
                // A discovery response can arrive before Discord counts a
                // locally reserved Identify. Never add that slot back.
                window.remaining = window.remaining.min(limit.remaining);
                window.reset = window.reset.max(reset);
                window.max_concurrency = limit.max_concurrency;
                return Ok(());
            }
        }
        self.window = Some(Window {
            shard_count: shard.total,
            max_concurrency: limit.max_concurrency,
            remaining: limit.remaining,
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
        if now >= window.reset {
            return Err(GatewayError::IdentifyRequired);
        }
        if window.shard_count != shard.total {
            return Err(GatewayError::ShardCountConflict);
        }
        if window.remaining == 0 {
            return Err(GatewayError::SessionStartLimited {
                retry_after: window.reset - now,
            });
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
