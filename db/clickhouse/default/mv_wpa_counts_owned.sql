CREATE MATERIALIZED VIEW default.mv_wpa_counts_owned TO default.wpa_counts_owned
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
AS SELECT
    owned_id,
    day,
    rank,
    tier,
    hero_id,
    item_id,
    tb5,
    wpbin,
    toInt64(count()) AS n,
    toInt64(sum(won)) AS w,
    toInt64(sum(f0)) AS m0,
    toInt64(sum(f1)) AS m1
FROM
(
    SELECT
        *,
        toUInt8(row_number() OVER (PARTITION BY owned_id, match_id, item_id, tier, hero_id, intDiv(t, 600), wpbin ORDER BY t ASC, hero_id ASC) = 1) AS f0,
        toUInt8(row_number() OVER (PARTITION BY owned_id, match_id, item_id, tier, intDiv(t, 600), wpbin ORDER BY t ASC, hero_id ASC) = 1) AS f1
    FROM
    (
        SELECT
            * EXCEPT owned,
            arrayJoin(owned) AS owned_id
        FROM
        (
            SELECT
                match_id,
                day,
                rank,
                tier,
                hero_id,
                item_id,
                t,
                won,
                toInt16(intDiv(t, 300)) AS tb5,
                toInt8(least(9, greatest(0, floor(round(wp, 12) * 10)))) AS wpbin,
                trip,
                comp,
                owned
            FROM
            (
                SELECT
                    match_id,
                    toDate(start_time, 'UTC') AS day,
                    if(badge IS NULL, toInt8(-1), toInt8(intDiv(assumeNotNull(badge), 10))) AS rank,
                    tier,
                    hero_id,
                    item_id,
                    t,
                    trip,
                    comp,
                    owned,
                    toInt16(intDiv(t, 60)) AS tb,
                    if(team = 0, 1, -1) AS ps,
                    toUInt8(if(team = 0, team0_won, 1 - team0_won)) AS won,
                    dictGetOrDefault('default.wpa_params_dict', 'value', 'wp_k', toFloat64(20.)) AS wpk,
                    toInt8(sign(ps * nw0) * arrayCount(e -> (abs(ps * nw0) > e), dictGet('default.wpa_edges_dict', 'nw', toUInt64(tb)))) AS nw_b,
                    toInt8(sign(ps * held0) * arrayCount(e -> (abs(ps * held0) > e), dictGet('default.wpa_edges_dict', 'hd', toUInt64(tb)))) AS hd_b,
                    toInt8(greatest(-6, least(6, ps * obj0))) AS obj_b,
                    toInt8(greatest(-4, least(4, ps * dead0))) AS dead_b,
                    arrayFold((acc, v) -> if((v.3) > 0, (((v.3) * ((v.2) / (v.1))) + (wpk * acc)) / ((v.3) + wpk), acc), [dictGetOrDefault('default.wpa_wp_dict', ('pts', 'wins', 'm'), tuple(toUInt8(0), if(0 >= 1, tb, -1), if(0 >= 2, nw_b, -128), if(0 >= 3, hd_b, -128), if(0 >= 4, obj_b, -128), if(0 >= 5, dead_b, -128)), (0., 0., 0.)), dictGetOrDefault('default.wpa_wp_dict', ('pts', 'wins', 'm'), tuple(toUInt8(1), if(1 >= 1, tb, -1), if(1 >= 2, nw_b, -128), if(1 >= 3, hd_b, -128), if(1 >= 4, obj_b, -128), if(1 >= 5, dead_b, -128)), (0., 0., 0.)), dictGetOrDefault('default.wpa_wp_dict', ('pts', 'wins', 'm'), tuple(toUInt8(2), if(2 >= 1, tb, -1), if(2 >= 2, nw_b, -128), if(2 >= 3, hd_b, -128), if(2 >= 4, obj_b, -128), if(2 >= 5, dead_b, -128)), (0., 0., 0.)), dictGetOrDefault('default.wpa_wp_dict', ('pts', 'wins', 'm'), tuple(toUInt8(3), if(3 >= 1, tb, -1), if(3 >= 2, nw_b, -128), if(3 >= 3, hd_b, -128), if(3 >= 4, obj_b, -128), if(3 >= 5, dead_b, -128)), (0., 0., 0.)), dictGetOrDefault('default.wpa_wp_dict', ('pts', 'wins', 'm'), tuple(toUInt8(4), if(4 >= 1, tb, -1), if(4 >= 2, nw_b, -128), if(4 >= 3, hd_b, -128), if(4 >= 4, obj_b, -128), if(4 >= 5, dead_b, -128)), (0., 0., 0.)), dictGetOrDefault('default.wpa_wp_dict', ('pts', 'wins', 'm'), tuple(toUInt8(5), if(5 >= 1, tb, -1), if(5 >= 2, nw_b, -128), if(5 >= 3, hd_b, -128), if(5 >= 4, obj_b, -128), if(5 >= 5, dead_b, -128)), (0., 0., 0.))], toFloat64(0.5)) AS wp
                FROM default.wpa_owned_batch
                ARRAY JOIN
                    p_hero AS hero_id,
                    p_team AS team,
                    p_item AS item_id,
                    p_tier AS tier,
                    p_t AS t,
                    p_trip AS trip,
                    p_comp AS comp,
                    p_owned AS owned,
                    p_nw AS nw0,
                    p_held AS held0,
                    p_obj AS obj0,
                    p_dead AS dead0
                WHERE valid = 1
            )
        )
    )
)
GROUP BY
    owned_id,
    day,
    rank,
    tier,
    hero_id,
    item_id,
    tb5,
    wpbin;
