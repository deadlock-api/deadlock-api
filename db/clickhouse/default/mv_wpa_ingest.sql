CREATE MATERIALIZED VIEW default.mv_wpa_ingest TO default.wpa_match_batch
(
    `match_id` UInt64,
    `start_time` DateTime,
    `created_at` DateTime,
    `ingested_at` DateTime64(3),
    `duration_s` UInt32,
    `team0_won` UInt8,
    `badge` Nullable(Int32),
    `unknown_items` UInt32,
    `valid` UInt8,
    `g_t` Array(UInt32),
    `g_nw` Array(Int64),
    `g_held` Array(Int64),
    `g_obj` Array(Int32),
    `g_dead` Array(Int32),
    `p_account` Array(UInt32),
    `p_hero` Array(UInt8),
    `p_team` Array(UInt8),
    `p_item` Array(UInt32),
    `p_tier` Array(UInt8),
    `p_t` Array(UInt32),
    `p_trip` Array(UInt8),
    `p_comp` Array(UInt8),
    `p_held_buyer` Array(Int64),
    `p_unspent` Array(Nullable(Int64)),
    `p_nw` Array(Int64),
    `p_held` Array(Int64),
    `p_obj` Array(Int32),
    `p_dead` Array(Int32)
)
AS SELECT
    match_id,
    start_time,
    created_at,
    ingested_at,
    duration_s,
    team0_won,
    badge,
    unknown_items,
    valid,
    g_t,
    g_nw,
    g_held,
    g_obj,
    g_dead,
    p_account,
    p_hero,
    p_team,
    p_item,
    p_tier,
    p_t,
    p_trip,
    p_comp,
    p_held_buyer,
    p_unspent,
    p_nw,
    p_held,
    p_obj,
    p_dead
FROM
(
    SELECT
        match_id,
        m_start AS start_time,
        m_created AS created_at,
        now64(3) AS ingested_at,
        m_duration AS duration_s,
        toUInt8(wt = 'Team0') AS team0_won,
        toNullable(toInt32(badge0)) AS badge,
        toUInt32(m_unknown) AS unknown_items,
        m_valid AS valid,
        arrayMap(x -> toUInt32(x), range(60, if(m_valid = 1, toUInt64(m_duration), 60), 60)) AS g_t,
        arrayMap(gt -> if(arrayLastIndex(tt -> (toInt64(tt) <= (toInt64(gt) - 1)), tick_t) = 0, 0, tick_nw[arrayLastIndex(tt -> (toInt64(tt) <= (toInt64(gt) - 1)), tick_t)]), g_t) AS g_nw,
        arrayMap(gt -> arraySum(arrayMap(e -> if((e.1) <= (toInt64(gt) - 1), e.2, 0), held_ev)), g_t) AS g_held,
        arrayMap(gt -> toInt32(arraySum(arrayMap(e -> if((e.1) <= (toInt64(gt) - 1), e.2, 0), obj_ev))), g_t) AS g_obj,
        arrayMap(gt -> toInt32(greatest(-6, least(6, arraySum(arrayMap(e -> (if((e.1) <= (toInt64(gt) - 1), e.3, 0) - if((e.2) <= (toInt64(gt) - 1), e.3, 0)), deaths))))), g_t) AS g_dead,
        arrayFlatten(arrayMap(j -> arrayMap(x -> (j, x.1, x.2, x.3, x.4, x.5, x.6), arrayFilter(x -> (NOT (((x.4) = 1) AND ((x.3) = (x.2)))), shops[j])), arrayEnumerate(if(m_valid = 1, accs, [])))) AS buys,
        arrayMap(b -> (accs[b.1]), buys) AS p_account,
        arrayMap(b -> (heroes[b.1]), buys) AS p_hero,
        arrayMap(b -> (teams[b.1]), buys) AS p_team,
        arrayMap(b -> (b.2), buys) AS p_item,
        arrayMap(b -> (b.7), buys) AS p_tier,
        arrayMap(b -> (b.3), buys) AS p_t,
        arrayMap(b -> toUInt8(arrayCount(o -> (abs(toInt64(o.2) - toInt64(b.3)) < 20), arrayFilter(x -> (NOT (((x.4) = 1) AND ((x.3) = (x.2)))), shops[b.1])) > 1), buys) AS p_trip,
        arrayMap(b -> toUInt8(arrayExists(o -> (((o.4) = 1) AND ((o.3) = (b.3)) AND ((o.3) > (o.2)) AND has(dictGet('default.upgrade_items_dict', 'components', toUInt64(b.2)), o.1)), shops[b.1])), buys) AS p_comp,
        arrayMap(b -> arraySum(arrayMap(o -> (if(toInt64(o.2) <= (toInt64(b.3) - 1), o.5, 0) - if(((o.3) > 0) AND (toInt64(o.3) <= (toInt64(b.3) - 1)), o.5, 0)), shops[b.1])), buys) AS p_held_buyer,
        arrayMap(b -> arrayLast(tt -> (toInt64(tt) <= (toInt64(b.3) - 1)), tick_t), buys) AS p_tick,
        arrayMap((b, tk) -> if((tk > 0) AND has(arrayMap(y -> (y.1), pticks[b.1]), tk), toNullable(((arrayFirst(y -> ((y.1) = tk), pticks[b.1])).2) - arraySum(arrayMap(o -> (if(toInt64(o.2) <= toInt64(tk), o.5, 0) - if(((o.3) > 0) AND (toInt64(o.3) <= toInt64(tk)), o.5, 0)), shops[b.1]))), NULL), buys, p_tick) AS p_unspent,
        arrayMap(b -> if(arrayLastIndex(tt -> (toInt64(tt) <= (toInt64(b.3) - 1)), tick_t) = 0, 0, tick_nw[arrayLastIndex(tt -> (toInt64(tt) <= (toInt64(b.3) - 1)), tick_t)]), buys) AS p_nw,
        arrayMap(b -> arraySum(arrayMap(e -> if((e.1) <= (toInt64(b.3) - 1), e.2, 0), held_ev)), buys) AS p_held,
        arrayMap(b -> toInt32(arraySum(arrayMap(e -> if((e.1) <= (toInt64(b.3) - 1), e.2, 0), obj_ev))), buys) AS p_obj,
        arrayMap(b -> toInt32(greatest(-6, least(6, arraySum(arrayMap(e -> (if((e.1) <= (toInt64(b.3) - 1), e.3, 0) - if((e.2) <= (toInt64(b.3) - 1), e.3, 0)), deaths))))), buys) AS p_dead
    FROM
    (
        SELECT
            match_id,
            max(created_at) AS m_created,
            argMax(start_time, created_at) AS m_start,
            argMax(duration_s, created_at) AS m_duration,
            argMax(winning_team, created_at) AS wt,
            argMax(match_outcome, created_at) AS mo,
            argMax(average_badge, created_at) AS badge0,
            argMax(low_pri_pool, created_at) AS lp,
            argMax(new_player_pool, created_at) AS np,
            argMax(not_scored, created_at) AS ns,
            count() AS n,
            countIf(team = 'Team0') AS n0,
            countIf(team = 'Team1') AS n1,
            countIf((team = 'Team0') AND won) AS w0,
            countIf((team = 'Team1') AND won) AS w1,
            sum(unknown) AS m_unknown,
            toUInt8((n = 12) AND (n0 = 6) AND (n1 = 6) AND (mo = 'TeamWin') AND (((wt = 'Team0') AND (w0 = 6) AND (w1 = 0)) OR ((wt = 'Team1') AND (w1 = 6) AND (w0 = 0))) AND (NOT (ifNull(lp, false) OR ifNull(np, false) OR ifNull(ns, false)))) AS m_valid,
            groupArray(account_id) AS accs,
            groupArray(hero_id) AS heroes,
            groupArray(team_i) AS teams,
            groupArray(shop) AS shops,
            groupArray(ticks) AS pticks,
            groupArrayArray(arrayMap(x -> (x.1, s * (x.2)), ticks)) AS tick_pairs,
            arraySort(arrayDistinct(arrayMap(p -> (p.1), tick_pairs))) AS tick_t,
            arrayMap(x -> arraySum(arrayMap(p -> if((p.1) = x, p.2, 0), tick_pairs)), tick_t) AS tick_nw,
            groupArrayArray(arrayMap((dt, dd) -> (toInt64(dt), toInt64(dt) + toInt64(dd), s), d_t, d_dur)) AS deaths,
            groupArrayArray(arrayConcat(arrayMap(x -> (toInt64(x.2), s * (x.5)), shop), arrayMap(x -> (toInt64(x.3), (-s) * (x.5)), arrayFilter(x -> ((x.3) > 0), shop)))) AS held_ev,
            arrayFilter(e -> ((e.1) > 0), arrayZip(arrayMap(x -> toInt64(x), argMax(ob_t, created_at)), arrayMap(o -> toInt64(if(o = 'Team1', 1, -1)), argMax(ob_team, created_at)))) AS obj_ev
        FROM
        (
            SELECT
                match_id,
                created_at,
                start_time,
                duration_s,
                winning_team,
                match_outcome,
                average_badge,
                low_pri_pool,
                new_player_pool,
                not_scored,
                account_id,
                hero_id,
                won,
                team,
                toUInt8(team = 'Team1') AS team_i,
                toInt64(if(team = 'Team0', 1, -1)) AS s,
                `objectives.destroyed_time_s` AS ob_t,
                `objectives.team` AS ob_team,
                `death_details.game_time_s` AS d_t,
                `death_details.death_duration_s` AS d_dur,
                arrayCount(x -> (NOT (dictHas('default.upgrade_items_dict', toUInt64(x)) OR dictHas('default.ability_items_dict', toUInt64(x)))), `items.item_id`) AS unknown,
                arrayMap(x -> (x.1, x.2, x.3, x.4, toInt64(dictGet('default.upgrade_items_dict', 'cost', toUInt64(x.1))), dictGet('default.upgrade_items_dict', 'tier', toUInt64(x.1))), arrayFilter(x -> dictHas('default.upgrade_items_dict', toUInt64(x.1)), arrayZip(`items.item_id`, `items.game_time_s`, `items.sold_time_s`, `items.flags`))) AS shop,
                arrayZip(`stats.time_stamp_s`, arrayMap(x -> toInt64(x), `stats.net_worth`)) AS ticks
            FROM default.match_player
            WHERE match_id IN (
                SELECT match_id
                FROM default.match_player
                WHERE (game_mode = 'Normal') AND (match_mode IN ('Unranked', 'Ranked')) AND (start_time >= (now() - toIntervalDay(120))) AND (match_id NOT IN (
                    SELECT match_id
                    FROM default.wpa_matches
                    WHERE match_id IN (
                        SELECT match_id
                        FROM default.match_player
                    )
                ))
            )
            ORDER BY created_at DESC
            LIMIT 1 BY
                match_id,
                account_id
        )
        GROUP BY match_id
    )
)
SETTINGS allow_experimental_analyzer = 1;
