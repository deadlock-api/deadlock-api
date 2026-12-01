CREATE TABLE default.wpa_counts_owned
(
    `owned_id` UInt32,
    `day` Date,
    `rank` Int8,
    `tier` UInt8,
    `hero_id` UInt8,
    `item_id` UInt32,
    `tb5` Int16,
    `wpbin` Int8,
    `n` Int64,
    `w` Int64,
    `m0` Int64,
    `m1` Int64
)
ENGINE = SummingMergeTree((n, w, m0, m1))
PARTITION BY toYYYYMM(day)
ORDER BY (owned_id, day, tier, item_id, hero_id, rank, tb5, wpbin)
TTL day + toIntervalDay(69)
SETTINGS index_granularity = 8192;
