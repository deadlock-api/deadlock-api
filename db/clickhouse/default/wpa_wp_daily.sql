CREATE TABLE default.wpa_wp_daily
(
    `day` Date,
    `level` UInt8,
    `tb` Int16,
    `nw_b` Int8,
    `hd_b` Int8,
    `obj_b` Int8,
    `dead_b` Int8,
    `pts` Int64,
    `wins` Int64,
    `m` Int64
)
ENGINE = SummingMergeTree((pts, wins, m))
PARTITION BY toYYYYMM(day)
ORDER BY (level, tb, nw_b, hd_b, obj_b, dead_b, day)
TTL day + toIntervalDay(37)
SETTINGS index_granularity = 8192;
