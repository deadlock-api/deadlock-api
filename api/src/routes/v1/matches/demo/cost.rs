//! Combined resource cost of a demo query job, for a cost-based rate limit.
//!
//! Each resource a job uses is divided by that resource's capacity, giving the seconds of the
//! whole resource the job consumed ("capacity-seconds"), and the terms are summed. Nothing is
//! weighted by hand: a resource counts in proportion to how much of its capacity a job takes.
//!
//! Shadow mode: the cost is only logged on `Finished demo query job` (each term and the total), not
//! charged, so budgets and the memory term's weight can be chosen by replaying the logs first.

use super::worker::PhaseTimings;

/// The host's 1 Gbit/s link, shared by demo downloads and every other inbound byte.
const LINK_BYTES_PER_SEC: f64 = 125e6;

/// Capacity-seconds of one cost unit: the median job when the metric was introduced (2026-12-10),
/// so a typical demo query costs 1 unit. Fixed, so units stay comparable over time.
const UNIT_CAPACITY_SECONDS: f64 = 2.3;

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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typical_job_costs_about_one_unit() {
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

        let cost = JobCost::of(&timings);
        assert!((cost.link_in - 1.92).abs() < 1e-9);
        assert!((cost.cpu - 0.30625).abs() < 1e-9);
        assert!((0.9..1.1).contains(&cost.units()), "{cost:?}");
    }

    #[test]
    fn a_job_that_never_ran_costs_nothing() {
        assert!(JobCost::of(&PhaseTimings::default()).units().abs() < f64::EPSILON);
    }
}
