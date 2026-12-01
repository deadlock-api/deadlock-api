CREATE TABLE default.wpa_counts
(
    `day` Date,
    `rank` Int8,
    `tier` UInt8,
    `hero_id` UInt8,
    `item_id` UInt32,
    `tb5` Int16,
    `wpbin` Int8,
    `trip` UInt8,
    `comp` UInt8,
    `n` Int64,
    `w` Int64,
    `m0` Int64,
    `m1` Int64,
    `m2` Int64,
    `m3` Int64
)
ENGINE = SummingMergeTree((n, w, m0, m1, m2, m3))
PARTITION BY toYYYYMM(day)
ORDER BY (day, tier, item_id, hero_id, rank, tb5, wpbin, trip, comp)
TTL day + toIntervalDay(127)
SETTINGS index_granularity = 8192;
