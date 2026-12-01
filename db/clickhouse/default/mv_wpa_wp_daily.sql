CREATE MATERIALIZED VIEW default.mv_wpa_wp_daily TO default.wpa_wp_daily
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
AS SELECT
    day,
    toUInt8(level) AS level,
    if(level >= 1, tb, -1) AS tb,
    if(level >= 2, nw_b, -128) AS nw_b,
    if(level >= 3, hd_b, -128) AS hd_b,
    if(level >= 4, obj_b, -128) AS obj_b,
    if(level >= 5, dead_b, -128) AS dead_b,
    toInt64(count()) AS pts,
    toInt64(sum(won)) AS wins,
    toInt64(uniqExact(match_id)) AS m
FROM
(
    SELECT
        match_id,
        toDate(start_time, 'UTC') AS day,
        toInt16(intDiv(t, 60)) AS tb,
        if(view = 0, 1, -1) AS sg,
        toUInt8(if(view = 0, team0_won, 1 - team0_won)) AS won,
        toInt8(sign(sg * nw0) * arrayCount(e -> (abs(sg * nw0) > e), dictGet('default.wpa_edges_dict', 'nw', toUInt64(tb)))) AS nw_b,
        toInt8(sign(sg * held0) * arrayCount(e -> (abs(sg * held0) > e), dictGet('default.wpa_edges_dict', 'hd', toUInt64(tb)))) AS hd_b,
        toInt8(greatest(-6, least(6, sg * obj0))) AS obj_b,
        toInt8(greatest(-4, least(4, sg * dead0))) AS dead_b
    FROM default.wpa_match_batch
    ARRAY JOIN
        g_t AS t,
        g_nw AS nw0,
        g_held AS held0,
        g_obj AS obj0,
        g_dead AS dead0
    ARRAY JOIN [0, 1] AS view
    WHERE valid = 1
)
ARRAY JOIN range(6) AS level
GROUP BY
    day,
    level,
    tb,
    nw_b,
    hd_b,
    obj_b,
    dead_b;
