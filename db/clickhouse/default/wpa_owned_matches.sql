CREATE TABLE default.wpa_owned_matches
(
    `match_id` UInt64,
    `day` Date,
    `counted_at` DateTime64(3)
)
ENGINE = ReplacingMergeTree
ORDER BY match_id
TTL day + toIntervalDay(69)
SETTINGS index_granularity = 8192;
