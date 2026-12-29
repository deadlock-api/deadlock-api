CREATE TABLE default.wpa_draft_daily
(
    `day` Date,
    `kind` UInt8,
    `h1` UInt8,
    `h2` UInt8,
    `n` Int64,
    `w` Int64
)
ENGINE = SummingMergeTree((n, w))
PARTITION BY toYYYYMM(day)
ORDER BY (kind, h1, h2, day)
TTL day + toIntervalDay(37)
SETTINGS index_granularity = 8192;
