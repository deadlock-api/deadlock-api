CREATE TABLE default.wpa_matches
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
ENGINE = ReplacingMergeTree
ORDER BY match_id
TTL start_time + toIntervalDay(121)
SETTINGS index_granularity = 8192;
