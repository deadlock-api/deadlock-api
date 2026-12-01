CREATE MATERIALIZED VIEW default.mv_wpa_matches TO default.wpa_matches
(
    `match_id` UInt64,
    `day` Date,
    `start_time` DateTime,
    `created_at` DateTime64(3),
    `ingested_at` DateTime64(3),
    `valid` UInt8,
    `badge` Nullable(Int32),
    `unknown_items` UInt32,
    `purchases` UInt32
)
AS SELECT
    match_id,
    toDate(start_time, 'UTC') AS day,
    start_time,
    created_at,
    ingested_at,
    valid,
    badge,
    unknown_items,
    toUInt32(length(p_item)) AS purchases
FROM default.wpa_match_batch;
