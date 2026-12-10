//! Cost-based rate limit of demo query jobs.
//!
//! Each resource a job uses is divided by that resource's capacity, giving the seconds of the
//! whole resource the job consumed ("capacity-seconds"), and the terms are summed. Nothing is
//! weighted by hand: a resource counts in proportion to how much of its capacity a job takes.
//!
//! A job's cost is only known once it has run, so a submit is admitted while one unit of
//! [`BUDGET`] is left and charged that unit, and the worker records the rest when the job
//! finishes ([`charge_finished`]), taking the client past its budget until enough of it has left
//! the window. [`acquire_slot`] caps how many jobs a client may have queued or running, so a burst
//! of submits cannot all pass the one-unit check before any of them is charged.

use core::num::NonZeroU64;
use core::time::Duration;
use std::sync::LazyLock;

use super::worker::{AVG_JOB_SECONDS, PhaseTimings};
use crate::error::{APIError, APIResult};
use crate::services::client_slots::{ClientSlot, ClientSlots};
use crate::services::rate_limiter::extractor::RateLimitKey;
use crate::services::rate_limiter::{Limits, Quota, RateLimit, RateLimitClient, Scope};

/// The host's 1 Gbit/s link, shared by demo downloads and every other inbound byte.
const LINK_BYTES_PER_SEC: f64 = 125e6;

/// Capacity-seconds of one cost unit: a tenth of the median job when the cost was introduced
/// (2026-12-10), so a typical demo query costs about 10 units. Fixed, so units stay comparable
/// over time. Logs before the limit was enforced used units 10x this size.
const UNIT_CAPACITY_SECONDS: f64 = 0.23;

/// Budgets of cost units. Over 18 hours of 2026-12-10 (11.6k jobs, ~640/h) a job cost 12 units at
/// the median, 25 at p90 and 47 at p99, up to 108 for whole-match queries over many entity tables;
/// all jobs together peaked at ~10k units an hour. Replayed through these budgets, only the one
/// client running such whole-match queries all day (~3600 units an hour, 42% of all units) is held
/// back, to ~60% of its jobs; every other client keeps all of them (at 2000/h per
/// address, two clients with typical jobs start losing 6–9%). Per job they are the old flat
/// 200 and 400 submits an hour at today's typical job, so download-bound clients keep their
/// limits and clients running parse- and memory-heavy queries pay for them. The global budget is
/// today's busiest hour: the worst case for the host link is the same as the old 1200 submits an
/// hour (~80 MB/s if every unit were download).
pub(super) const BUDGET: RateLimit = RateLimit::new(
    "demo_query",
    &[
        Quota::new(Scope::Ip, 2_500, Duration::from_hours(1)),
        Quota::new(Scope::Key, 5_000, Duration::from_hours(1)),
        Quota::new(Scope::Global, 10_000, Duration::from_hours(1)),
    ],
);

/// Jobs a client may have queued or running at once on one replica. Jobs are charged when they
/// finish, so this bounds how far a burst can take a client past [`BUDGET`]: 8 jobs at the p99
/// cost are ~15% of the per-address budget. The busiest clients had at most 10 in flight on
/// 2026-12-10, a handful 5–10.
static SLOTS: LazyLock<ClientSlots> = LazyLock::new(|| ClientSlots::new(8));

/// [`BUDGET`] for the endpoint's rate limit table.
pub(super) fn limits() -> Limits<'static> {
    Limits::from(BUDGET).unit(" units").note(
        "Jobs are charged for the resources they use, in units: the demo download and the \
         result upload over the server's network link, parse and query CPU time, and the memory \
         the parsed tables hold while the queries run. A typical job costs about 10 units; a \
         query over every tick of many entity tables (pawns, controllers, NPCs, ...) costs up to \
         about 100. Each submission costs 1 unit up front, deduplicated and rejected ones too, and \
         the rest of a job's cost is charged once it finishes (`cost_units` in the status \
         response), which can take you past the limit until it leaves the window. Select only \
         the tables and columns you need, and run several queries over one demo as one job \
         (`queries`), to pay for the download and parse once. At most 8 of your jobs can be \
         queued or running at once.",
    )
}

/// Takes one of the client's job slots, held by the job until it has finished and been charged.
pub(super) fn acquire_slot(client: &RateLimitKey) -> APIResult<ClientSlot> {
    SLOTS
        .acquire(client.client_id())
        .ok_or(APIError::TooManyInFlight {
            limit: SLOTS.limit(),
            what: "demo query jobs can be queued or running",
            retry_after: Duration::from_secs(AVG_JOB_SECONDS),
        })
}

/// Charges `client` the rest of a finished job's cost, past the unit its submit was charged.
pub(super) async fn charge_finished(
    rate_limit_client: &RateLimitClient,
    client: &RateLimitKey,
    cost: &JobCost,
) {
    if let Some(rest) = NonZeroU64::new(cost.charged_units().get().saturating_sub(1)) {
        rate_limit_client.record(client, BUDGET, rest).await;
    }
}

/// What a job consumed: each field is seconds of that whole resource.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(super) struct JobCost {
    /// Downloading the demo, over the host link.
    pub(super) link_in: f64,
    /// Uploading the result artifacts, over the host link.
    pub(super) link_out: f64,
    /// Parse thread time plus query time, over the demo parse threads.
    pub(super) cpu: f64,
    /// Memory held in the shared demo-query pool times how long it was held, over the pool: the
    /// demo bytes while parsing, then the parsed tables while the queries run and upload.
    pub(super) mem: f64,
}

impl JobCost {
    #[expect(
        clippy::cast_precision_loss,
        reason = "byte and millisecond counts far below 2^52; the cost is an estimate"
    )]
    pub(super) fn of(timings: &PhaseTimings) -> Self {
        let stats = &timings.parse_stats;
        let ms = |v: u64| v as f64 / 1000.0;
        let pool_bytes = demofusion::MEMORY_POOL_BYTES as f64;
        let held_tables_s = ms(timings.query_ms) + ms(timings.upload_tail_ms);
        Self {
            link_in: timings.compressed_bytes as f64 / LINK_BYTES_PER_SEC,
            link_out: timings.artifact_bytes as f64 / LINK_BYTES_PER_SEC,
            cpu: (ms(stats.parse_thread_ms) + ms(timings.query_ms))
                / demofusion::PARSE_THREADS as f64,
            mem: (timings.demo_bytes as f64 * ms(stats.parse_ms)
                + stats.table_bytes as f64 * held_tables_s)
                / pool_bytes,
        }
    }

    pub(super) fn capacity_seconds(&self) -> f64 {
        self.link_in + self.link_out + self.cpu + self.mem
    }

    pub(super) fn units(&self) -> f64 {
        self.capacity_seconds() / UNIT_CAPACITY_SECONDS
    }

    /// The [`BUDGET`] units the job is charged: each started unit, and at least the one its
    /// submit was charged.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the cost is non-negative and the cast saturates"
    )]
    pub(super) fn charged_units(&self) -> NonZeroU64 {
        NonZeroU64::new(self.units().ceil() as u64).unwrap_or(NonZeroU64::MIN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typical_job() -> PhaseTimings {
        // The median job's shape in the 2026-12-10 logs.
        let mut timings = PhaseTimings {
            compressed_bytes: 240_000_000,
            demo_bytes: 390_000_000,
            artifact_bytes: 2_000,
            query_ms: 150,
            upload_tail_ms: 450,
            ..PhaseTimings::default()
        };
        timings.parse_stats.parse_thread_ms = 2_300;
        timings.parse_stats.parse_ms = 500;
        timings.parse_stats.table_bytes = 40_000_000;
        timings
    }

    #[test]
    fn typical_job_costs_about_ten_units() {
        let cost = JobCost::of(&typical_job());
        assert!((cost.link_in - 1.92).abs() < 1e-9);
        assert!((cost.cpu - 0.30625).abs() < 1e-9);
        assert!((9.0..11.0).contains(&cost.units()), "{cost:?}");
        assert_eq!(cost.charged_units().get(), 10);
    }

    #[test]
    fn a_job_that_never_ran_costs_the_submit_unit() {
        let cost = JobCost::of(&PhaseTimings::default());
        assert!(cost.units().abs() < f64::EPSILON);
        assert_eq!(cost.charged_units(), NonZeroU64::MIN);
    }

    #[test]
    fn charges_each_started_unit() {
        let cost = |capacity_seconds: f64| JobCost {
            link_in: capacity_seconds,
            ..JobCost::default()
        };
        assert_eq!(cost(0.01).charged_units().get(), 1);
        assert_eq!(cost(UNIT_CAPACITY_SECONDS * 1.5).charged_units().get(), 2);
        assert_eq!(cost(UNIT_CAPACITY_SECONDS * 29.5).charged_units().get(), 30);
        assert_eq!(cost(f64::INFINITY).charged_units().get(), u64::MAX);
    }
}
