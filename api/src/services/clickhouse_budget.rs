//! The budget of `ClickHouse` reads shared by analytics and their aliases, player statistics and
//! match history routes, command resolvers, bulk metadata and GraphQL.
//! They run variable-cost queries on the same database, so separate budgets would let a
//! client throttled on one move its load to another.
//!
//! A request is charged each started megabyte of compressed data `ClickHouse` reads for it from disk
//! or the page cache (`ReadCompressedBytes`), weighted by endpoint ([`Endpoint::weight_tenths`]).
//! Bytes read track the CPU a query takes far better than its parameters do (a time-window scan
//! reads from a few MB to GBs) and, unlike its duration, do not grow while `ClickHouse` is busy.
//! Compressed bytes track it more evenly across endpoints than uncompressed ones, as decompressing
//! is most of the work, and columns found in the columns cache cost nothing. The cost is only known once
//! the queries have run, so [`admit`] admits a request while one unit is left, and [`Charge`] adds
//! its measured cost afterwards, also if they failed or the client hung up, taking the client past its budget until enough of it has left the
//! window.

use core::num::NonZeroU64;
use core::time::Duration;
use std::sync::LazyLock;

use crate::context::AppState;
use crate::error::{APIError, APIResult};
use crate::services::ch_cost;
use crate::services::client_slots::{ClientSlot, ClientSlots};
use crate::services::rate_limiter::extractor::RateLimitKey;
use crate::services::rate_limiter::{Limits, Quota, RateLimit, Scope, Status};

/// One unit of [`BUDGET`].
const COST_UNIT_BYTES: u64 = 1_000_000;

/// Which endpoints a request was for: a compressed megabyte read costs the database a different
/// amount on each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Endpoint {
    Analytics,
    BulkMetadata,
    GraphQL,
}

impl Endpoint {
    /// How many units a compressed megabyte read counts for, in tenths. Over three hours of
    /// 2026-11-25 on the native protocol, a compressed megabyte read cost 15-22 core-ms of
    /// `ClickHouse` CPU on the analytics endpoints, 47-58 on bulk metadata (~2.7x) and ~28 on
    /// GraphQL (~1.5x, few queries): those read wide columns
    /// of scattered matches, which are decompressed a whole block at a time, while analytics read
    /// narrow, recent and cached columns. Weighting them relative to analytics charges a
    /// core-second the same everywhere.
    const fn weight_tenths(self) -> u64 {
        match self {
            Self::Analytics => 10,
            Self::BulkMetadata => 27,
            Self::GraphQL => 15,
        }
    }
}

/// Budgets of [`COST_UNIT_BYTES`]: the budgets of uncompressed megabytes (100 GB/min and
/// 250 GB/h per address, 400 GB/min and 2 TB/h per key) times 0.26. Replaying the requests of
/// 2026-11-25 under both formulas, analytics clients are charged 0.26x (median per client-hour
/// 0.25x) of what the uncompressed formula charged them, so they keep their limits; the
/// requests that reach `ClickHouse` read much from its columns cache, so their compressed
/// share is below the ~0.33 of all its analytics queries. Bulk metadata ends up ~1.4x looser
/// than before, in line with its CPU per compressed megabyte.
/// Replayed on the week to 2026-11-24, when analytics, bulk metadata and GraphQL read ~427 TB a
/// day, the uncompressed budgets rejected ~37% of what clients without a key read, and only 344
/// of their 174k addresses lost more than 5% of their reads (21 of them browsers). Only one key
/// reached them, deadlocklabs (~5.8 TB/h on average, ~66% rejected). The per-minute budgets are
/// generous on purpose: one page firing several uncached ~1 GB analytics queries at once is a
/// normal burst, and a 50 GB/min budget cut off 119 browsers; the hourly ones are what hold back
/// sustained sweeps.
pub(crate) const BUDGET: RateLimit = RateLimit::new(
    "clickhouse_cost",
    &[
        Quota::new(Scope::Ip, 26_000, Duration::from_mins(1)),
        Quota::new(Scope::Ip, 65_000, Duration::from_hours(1)),
        Quota::new(Scope::Key, 104_000, Duration::from_mins(1)),
        Quota::new(Scope::Key, 520_000, Duration::from_hours(1)),
    ],
);

/// How [`BUDGET`] counts, for the endpoint docs.
macro_rules! cost_docs {
    () => {
        "The ClickHouse budget is shared by analytics routes and their aliases, player rank distribution, \
         hero stats, mate stats, enemy stats, year recap, match history, recent matches, both command \
         resolvers, `GET /v1/matches/metadata` and `POST /v1/graphql`. \
         Requests are charged for the compressed megabytes ClickHouse reads \
         (see the `X-CH-Read-Compressed-Bytes` response header). Each megabyte counts as one unit by default, \
         2.7 units on `GET /v1/matches/metadata` and 1.5 units on `POST /v1/graphql`. Responses served from a cache \
         cost next to nothing. A request is admitted while any budget is left, so an expensive one \
         can take you past the limit until its cost leaves the window. Queries that time out or that \
         you cancel are charged for what they read. Narrow time ranges and \
         filters, request fewer matches or select fewer fields to read less. At most 16 of your \
         requests to these endpoints run at once on each server; more get a 429 with \
         `Retry-After: 1`."
    };
}
pub(crate) use cost_docs;

/// [`BUDGET`] for an endpoint's rate limit table.
pub(crate) fn limits() -> Limits<'static> {
    Limits::from(BUDGET).unit(" MB").note(cost_docs!())
}

/// Requests a client may have in flight at once on one replica, over all of these endpoints.
/// [`BUDGET`] admits every request while one unit is left, so without it a burst sent all at once
/// would run in full before its cost is recorded. The busiest bulk metadata clients peaked at
/// 24–30 in flight across both replicas in the week to 2026-11-19.
static SLOTS: LazyLock<ClientSlots> = LazyLock::new(|| ClientSlots::new(16));

/// Takes one of the client's in-flight slots, held until the returned [`ClientSlot`] drops.
pub(crate) fn acquire_slot(client: &RateLimitKey) -> APIResult<ClientSlot> {
    SLOTS
        .acquire(client.client_id())
        .ok_or(APIError::TooManyInFlight {
            limit: SLOTS.limit(),
            what: "requests to the analytics, bulk metadata and GraphQL endpoints run",
            retry_after: Duration::from_secs(1),
        })
}

/// Admits a request if the client has budget left, charging the first unit of its cost. Returns
/// the status of the tightest quota for the rate limit headers.
pub(crate) async fn admit(state: &AppState, client: &RateLimitKey) -> APIResult<Option<Status>> {
    state.rate_limit_client.check(client, BUDGET).await
}

/// An admitted request whose cost is still to be charged. [`Self::record`] it once its queries
/// have finished. Dropping it first, as when the client hangs up mid-query, charges what they cost
/// until then in the background, so hanging up doesn't make a query free.
#[must_use = "dropping it at once charges the request before its queries ran"]
pub(crate) struct Charge {
    /// `None` once charged.
    pending: Option<(AppState, RateLimitKey)>,
    endpoint: Endpoint,
}

impl Charge {
    /// Call it after [`admit`], in the same [`ch_cost::track`] scope as the request's queries.
    pub(crate) fn new(state: &AppState, client: &RateLimitKey, endpoint: Endpoint) -> Self {
        Self {
            pending: Some((state.clone(), client.clone())),
            endpoint,
        }
    }

    /// Records what the request's `ClickHouse` queries read past the unit [`admit`] charged,
    /// weighted for the endpoint.
    pub(crate) async fn record(mut self) {
        // Stays pending while recording, so a client hanging up now is still charged.
        if let Some(rest) = self.rest()
            && let Some((state, client)) = &self.pending
        {
            state.rate_limit_client.record(client, BUDGET, rest).await;
        }
        self.pending = None;
    }

    fn rest(&self) -> Option<NonZeroU64> {
        let cost = cost_units(ch_cost::current().read_compressed_bytes, self.endpoint);
        NonZeroU64::new(cost.get().saturating_sub(1))
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        if let Some((state, client)) = self.pending.take()
            && let Some(rest) = self.rest()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(async move {
                state.rate_limit_client.record(&client, BUDGET, rest).await;
            });
        }
    }
}

/// The [`BUDGET`] units for `read_compressed_bytes` read for `endpoint`, at least 1.
fn cost_units(read_compressed_bytes: u64, endpoint: Endpoint) -> NonZeroU64 {
    let units = u128::from(read_compressed_bytes)
        .saturating_mul(u128::from(endpoint.weight_tenths()))
        .div_ceil(u128::from(COST_UNIT_BYTES).saturating_mul(10));
    NonZeroU64::new(u64::try_from(units).unwrap_or(u64::MAX)).unwrap_or(NonZeroU64::MIN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn costs_each_started_megabyte_and_at_least_one() {
        let analytics = |bytes| cost_units(bytes, Endpoint::Analytics).get();
        assert_eq!(analytics(0), 1);
        assert_eq!(analytics(1), 1);
        assert_eq!(analytics(1_000_000), 1);
        assert_eq!(analytics(1_000_001), 2);
        assert_eq!(analytics(2_500_000_000), 2_500);
        assert_eq!(analytics(u64::MAX), u64::MAX.div_ceil(1_000_000));
    }

    #[test]
    fn weighs_megabytes_by_endpoint() {
        assert_eq!(
            cost_units(2_500_000_000, Endpoint::BulkMetadata).get(),
            6_750
        );
        assert_eq!(cost_units(2_500_000_000, Endpoint::GraphQL).get(), 3_750);
        // 0.1 MB of bulk metadata counts as 0.27 units, rounded up.
        assert_eq!(cost_units(100_000, Endpoint::BulkMetadata).get(), 1);
        assert_eq!(
            cost_units(u64::MAX, Endpoint::BulkMetadata).get(),
            u64::try_from((u128::from(u64::MAX) * 27).div_ceil(10_000_000)).unwrap()
        );
    }
}
