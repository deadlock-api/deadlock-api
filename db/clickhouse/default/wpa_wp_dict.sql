CREATE DICTIONARY default.wpa_wp_dict
(
    `level` UInt8,
    `tb` Int16,
    `nw_b` Int8,
    `hd_b` Int8,
    `obj_b` Int8,
    `dead_b` Int8,
    `pts` Float64,
    `wins` Float64,
    `m` Float64
)
PRIMARY KEY level, tb, nw_b, hd_b, obj_b, dead_b
SOURCE(CLICKHOUSE(HOST 'localhost' PORT 9000 USER 'api_readonly_user' PASSWORD '[HIDDEN]' DB 'default' QUERY 'SELECT level, tb, nw_b, hd_b, obj_b, dead_b, toFloat64(sum(pts)) AS pts, toFloat64(sum(wins)) AS wins,\n    toFloat64(sum(m)) AS m FROM default.wpa_wp_daily WHERE day >= today() - 30 GROUP BY level, tb, nw_b, hd_b, obj_b, dead_b'))
LIFETIME(MIN 3000 MAX 3600)
LAYOUT(COMPLEX_KEY_HASHED());
