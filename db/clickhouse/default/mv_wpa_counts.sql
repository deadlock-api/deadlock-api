CREATE MATERIALIZED VIEW default.mv_wpa_counts TO default.wpa_counts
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
AS SELECT
    day,
    rank,
    tier,
    hero_id,
    item_id,
    tb5,
    wpbin,
    trip,
    comp,
    toInt64(count()) AS n,
    toInt64(sum(won)) AS w,
    toInt64(sum(f0)) AS m0,
    toInt64(sum(f1)) AS m1,
    toInt64(sum(f2)) AS m2,
    toInt64(sum(f3)) AS m3
FROM
(
    SELECT
        *,
        toUInt8(row_number() OVER (PARTITION BY match_id, item_id, tier, hero_id, intDiv(t, 600), wpbin, trip, comp ORDER BY t ASC, hero_id ASC) = 1) AS f0,
        toUInt8(row_number() OVER (PARTITION BY match_id, item_id, tier, hero_id, intDiv(t, 600), wpbin, comp ORDER BY t ASC, hero_id ASC) = 1) AS f1,
        toUInt8(row_number() OVER (PARTITION BY match_id, item_id, tier, hero_id, intDiv(t, 600), wpbin ORDER BY t ASC, hero_id ASC) = 1) AS f2,
        toUInt8(row_number() OVER (PARTITION BY match_id, item_id, tier, intDiv(t, 600), wpbin ORDER BY t ASC, hero_id ASC) = 1) AS f3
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
            comp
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
                toInt16(intDiv(t, 60)) AS tb,
                if(team = 0, 1, -1) AS ps,
                toUInt8(if(team = 0, team0_won, 1 - team0_won)) AS won,
                dictGetOrDefault('default.wpa_params_dict', 'value', 'wp_k', toFloat64(20.)) AS wpk,
                toInt8(sign(ps * nw0) * arrayCount(e -> (abs(ps * nw0) > e), dictGet('default.wpa_edges_dict', 'nw', toUInt64(tb)))) AS nw_b,
                toInt8(sign(ps * held0) * arrayCount(e -> (abs(ps * held0) > e), dictGet('default.wpa_edges_dict', 'hd', toUInt64(tb)))) AS hd_b,
                toInt8(greatest(-6, least(6, ps * obj0))) AS obj_b,
                toInt8(greatest(-4, least(4, ps * dead0))) AS dead_b,
                arrayFold((acc, v) -> if((v.3) > 0, (((v.3) * ((v.2) / (v.1))) + (wpk * acc)) / ((v.3) + wpk), acc), [dictGetOrDefault('default.wpa_wp_dict', ('pts', 'wins', 'm'), tuple(toUInt8(0), if(0 >= 1, tb, -1), if(0 >= 2, nw_b, -128), if(0 >= 3, hd_b, -128), if(0 >= 4, obj_b, -128), if(0 >= 5, dead_b, -128)), (0., 0., 0.)), dictGetOrDefault('default.wpa_wp_dict', ('pts', 'wins', 'm'), tuple(toUInt8(1), if(1 >= 1, tb, -1), if(1 >= 2, nw_b, -128), if(1 >= 3, hd_b, -128), if(1 >= 4, obj_b, -128), if(1 >= 5, dead_b, -128)), (0., 0., 0.)), dictGetOrDefault('default.wpa_wp_dict', ('pts', 'wins', 'm'), tuple(toUInt8(2), if(2 >= 1, tb, -1), if(2 >= 2, nw_b, -128), if(2 >= 3, hd_b, -128), if(2 >= 4, obj_b, -128), if(2 >= 5, dead_b, -128)), (0., 0., 0.)), dictGetOrDefault('default.wpa_wp_dict', ('pts', 'wins', 'm'), tuple(toUInt8(3), if(3 >= 1, tb, -1), if(3 >= 2, nw_b, -128), if(3 >= 3, hd_b, -128), if(3 >= 4, obj_b, -128), if(3 >= 5, dead_b, -128)), (0., 0., 0.)), dictGetOrDefault('default.wpa_wp_dict', ('pts', 'wins', 'm'), tuple(toUInt8(4), if(4 >= 1, tb, -1), if(4 >= 2, nw_b, -128), if(4 >= 3, hd_b, -128), if(4 >= 4, obj_b, -128), if(4 >= 5, dead_b, -128)), (0., 0., 0.)), dictGetOrDefault('default.wpa_wp_dict', ('pts', 'wins', 'm'), tuple(toUInt8(5), if(5 >= 1, tb, -1), if(5 >= 2, nw_b, -128), if(5 >= 3, hd_b, -128), if(5 >= 4, obj_b, -128), if(5 >= 5, dead_b, -128)), (0., 0., 0.))], toFloat64(0.5)) AS wp_table,
                if(dok, if(team = 0, dhero0 - dhero1, dhero1 - dhero0), 0.) AS dr_hero,
                if(dok, if(team = 0, dsyn0 - dsyn1, dsyn1 - dsyn0), 0.) AS dr_syn,
                if(dok, if(team = 0, dcnt0, dcnt1), 0.) AS dr_cnt,
                greatest(0.000001, least(1 - 0.000001, wp_table)) AS wpt,
                1 / (1 + exp(-(((log(wpt / (1 - wpt)) + (dictGetOrDefault('default.wpa_params_dict', 'value', 'draft_w_hero', toFloat64(1.)) * dr_hero)) + (dictGetOrDefault('default.wpa_params_dict', 'value', 'draft_w_syn', toFloat64(1.)) * dr_syn)) + (dictGetOrDefault('default.wpa_params_dict', 'value', 'draft_w_cnt', toFloat64(1.)) * dr_cnt)))) AS wp
            FROM
            (
                SELECT
                    *,
                    arrayDistinct(arrayZip(p_account, p_hero, p_team)) AS dlu,
                    arrayMap(x -> (x.2), arrayFilter(x -> ((x.3) = 0), dlu)) AS dh0,
                    arrayMap(x -> (x.2), arrayFilter(x -> ((x.3) = 1), dlu)) AS dh1,
                    (length(dh0) = 6) AND (length(dh1) = 6) AS dok,
                    arraySum(arrayMap(h -> dictGetOrDefault('default.wpa_draft_dict', 'v', tuple(toUInt8(0), h, toUInt8(0)), toFloat64(0)), dh0)) AS dhero0,
                    arraySum(arrayMap(h -> dictGetOrDefault('default.wpa_draft_dict', 'v', tuple(toUInt8(0), h, toUInt8(0)), toFloat64(0)), dh1)) AS dhero1,
                    arraySum(arrayFlatten(arrayMap(i -> arrayMap(j -> dictGetOrDefault('default.wpa_draft_dict', 'v', tuple(toUInt8(1), least(dh0[i], dh0[j]), greatest(dh0[i], dh0[j])), toFloat64(0)), range(i + 1, length(dh0) + 1)), range(1, length(dh0) + 1)))) AS dsyn0,
                    arraySum(arrayFlatten(arrayMap(i -> arrayMap(j -> dictGetOrDefault('default.wpa_draft_dict', 'v', tuple(toUInt8(1), least(dh1[i], dh1[j]), greatest(dh1[i], dh1[j])), toFloat64(0)), range(i + 1, length(dh1) + 1)), range(1, length(dh1) + 1)))) AS dsyn1,
                    arraySum(arrayFlatten(arrayMap(a -> arrayMap(b -> dictGetOrDefault('default.wpa_draft_dict', 'v', tuple(toUInt8(2), a, b), toFloat64(0)), dh1), dh0))) AS dcnt0,
                    arraySum(arrayFlatten(arrayMap(a -> arrayMap(b -> dictGetOrDefault('default.wpa_draft_dict', 'v', tuple(toUInt8(2), a, b), toFloat64(0)), dh0), dh1))) AS dcnt1
                FROM default.wpa_match_batch
            )
            ARRAY JOIN
                p_hero AS hero_id,
                p_team AS team,
                p_item AS item_id,
                p_tier AS tier,
                p_t AS t,
                p_trip AS trip,
                p_comp AS comp,
                p_nw AS nw0,
                p_held AS held0,
                p_obj AS obj0,
                p_dead AS dead0
            WHERE valid = 1
        )
    )
)
GROUP BY
    day,
    rank,
    tier,
    hero_id,
    item_id,
    tb5,
    wpbin,
    trip,
    comp;
