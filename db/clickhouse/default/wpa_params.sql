CREATE TABLE default.wpa_params
(
    `name` String,
    `value` Float64,
    `updated_at` DateTime DEFAULT now(),
    `note` String DEFAULT ''
)
ENGINE = ReplacingMergeTree(updated_at)
ORDER BY name
SETTINGS index_granularity = 8192;
