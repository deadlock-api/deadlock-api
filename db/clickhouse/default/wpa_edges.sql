CREATE TABLE default.wpa_edges
(
    `tb` UInt16,
    `nw` Array(Float64),
    `hd` Array(Float64)
)
ENGINE = ReplacingMergeTree
ORDER BY tb
SETTINGS index_granularity = 8192;
