CREATE MATERIALIZED VIEW default.mv_wpa_owned_matches TO default.wpa_owned_matches
(
    `match_id` UInt64,
    `day` Date,
    `counted_at` DateTime64(3)
)
AS SELECT
    match_id,
    toDate(start_time, 'UTC') AS day,
    now64(3) AS counted_at
FROM default.wpa_owned_batch;
