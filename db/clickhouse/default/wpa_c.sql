CREATE VIEW default.wpa_c
AS WITH
    f AS
    (
        SELECT
            tier,
            hero_id,
            intDiv(tb5, 2) AS tb,
            wpbin,
            trip,
            comp,
            item_id,
            if({half_life:Float64} > 0, exp2((-dateDiff('day', day, {d_to:Date})) / {half_life:Float64}), 1.) AS wt,
            n * wt AS nw,
            w * wt AS ww,
            (n * wt) * wt AS nww,
            n AS nr,
            m0 * wt AS m0,
            m1 * wt AS m1,
            m2 * wt AS m2,
            m3 * wt AS m3
        FROM default.wpa_counts
        WHERE ((day >= {d_from:Date}) AND (day <= {d_to:Date})) AND ((rank >= {rank_lo:Int8}) AND (rank <= {rank_hi:Int8})) AND (empty({heroes:Array(UInt8)}) OR has({heroes:Array(UInt8)}, hero_id)) AND ((tb5 * 5) >= {min_from:UInt16}) AND ((tb5 * 5) < {min_to:UInt16})
    ),
    lv0 AS
    (
        SELECT
            tier,
            hero_id,
            tb,
            wpbin,
            trip,
            comp,
            item_id,
            sum(nw) AS n,
            sum(ww) AS w,
            sum(m0) AS m
        FROM f
        GROUP BY
            tier,
            hero_id,
            tb,
            wpbin,
            trip,
            comp,
            item_id
        HAVING n > 0
    ),
    b0 AS
    (
        SELECT
            tier,
            hero_id,
            tb,
            wpbin,
            trip,
            comp,
            item_id,
            (sum(w) OVER c - w) / (sum(n) OVER c - n) AS b,
            (sum(m) OVER c - m) >= 30 AS ok
        FROM lv0
        WINDOW c AS (PARTITION BY tier, hero_id, tb, wpbin, trip, comp)
    ),
    lv1 AS
    (
        SELECT
            tier,
            hero_id,
            tb,
            wpbin,
            comp,
            item_id,
            sum(nw) AS n,
            sum(ww) AS w,
            sum(m1) AS m
        FROM f
        GROUP BY
            tier,
            hero_id,
            tb,
            wpbin,
            comp,
            item_id
        HAVING n > 0
    ),
    b1 AS
    (
        SELECT
            tier,
            hero_id,
            tb,
            wpbin,
            comp,
            item_id,
            (sum(w) OVER c - w) / (sum(n) OVER c - n) AS b,
            (sum(m) OVER c - m) >= 30 AS ok
        FROM lv1
        WINDOW c AS (PARTITION BY tier, hero_id, tb, wpbin, comp)
    ),
    lv2 AS
    (
        SELECT
            tier,
            hero_id,
            tb,
            wpbin,
            item_id,
            sum(nw) AS n,
            sum(ww) AS w,
            sum(m2) AS m
        FROM f
        GROUP BY
            tier,
            hero_id,
            tb,
            wpbin,
            item_id
        HAVING n > 0
    ),
    b2 AS
    (
        SELECT
            tier,
            hero_id,
            tb,
            wpbin,
            item_id,
            (sum(w) OVER c - w) / (sum(n) OVER c - n) AS b,
            (sum(m) OVER c - m) >= 30 AS ok
        FROM lv2
        WINDOW c AS (PARTITION BY tier, hero_id, tb, wpbin)
    ),
    lv3 AS
    (
        SELECT
            tier,
            tb,
            wpbin,
            item_id,
            sum(nw) AS n,
            sum(ww) AS w,
            sum(m3) AS m
        FROM f
        GROUP BY
            tier,
            tb,
            wpbin,
            item_id
        HAVING n > 0
    ),
    b3 AS
    (
        SELECT
            tier,
            tb,
            wpbin,
            item_id,
            (sum(w) OVER c - w) / (sum(n) OVER c - n) AS b,
            (sum(m) OVER c - m) >= 30 AS ok
        FROM lv3
        WINDOW c AS (PARTITION BY tier, tb, wpbin)
    ),
    x AS
    (
        SELECT
            tier,
            hero_id,
            tb,
            wpbin,
            trip,
            comp,
            item_id,
            sum(nw) AS n,
            sum(ww) AS w,
            sum(nww) AS nn,
            sum(nr) AS nr
        FROM f
        GROUP BY
            tier,
            hero_id,
            tb,
            wpbin,
            trip,
            comp,
            item_id
        HAVING n > 0
    ),
    s AS
    (
        SELECT
            x.hero_id AS hero_id,
            x.item_id AS item_id,
            x.n AS n,
            x.w AS w,
            x.nn AS nn,
            x.nr AS nr,
            multiIf(b0.ok, b0.b, b1.ok, b1.b, b2.ok, b2.b, b3.ok, b3.b, NULL) AS baseline
        FROM x
        LEFT JOIN b0 ON (b0.tier = x.tier) AND (b0.hero_id = x.hero_id) AND (b0.tb = x.tb) AND (b0.wpbin = x.wpbin) AND (b0.trip = x.trip) AND (b0.comp = x.comp) AND (b0.item_id = x.item_id)
        LEFT JOIN b1 ON (b1.tier = x.tier) AND (b1.hero_id = x.hero_id) AND (b1.tb = x.tb) AND (b1.wpbin = x.wpbin) AND (b1.comp = x.comp) AND (b1.item_id = x.item_id)
        LEFT JOIN b2 ON (b2.tier = x.tier) AND (b2.hero_id = x.hero_id) AND (b2.tb = x.tb) AND (b2.wpbin = x.wpbin) AND (b2.item_id = x.item_id)
        LEFT JOIN b3 ON (b3.tier = x.tier) AND (b3.tb = x.tb) AND (b3.wpbin = x.wpbin) AND (b3.item_id = x.item_id)
    ),
    item AS
    (
        SELECT
            item_id,
            sum(nr) AS purchases,
            pow(sum(n), 2) / sum(nn) AS n_eff,
            (100 * sum(w - (n * baseline))) / sum(n) AS C
        FROM s
        WHERE baseline IS NOT NULL
        GROUP BY item_id
    ),
    hi AS
    (
        SELECT
            if({by_hero:UInt8} = 1, hero_id, toUInt8(0)) AS h_id,
            item_id,
            sum(nr) AS purchases,
            pow(sum(n), 2) / sum(nn) AS n_eff,
            (100 * sum(w - (n * baseline))) / sum(n) AS C_raw
        FROM s
        WHERE baseline IS NOT NULL
        GROUP BY
            h_id,
            item_id
    )
SELECT
    hi.h_id AS hero_id,
    hi.item_id AS item_id,
    dictGet('default.upgrade_items_dict', 'name', toUInt64(hi.item_id)) AS name,
    dictGet('default.upgrade_items_dict', 'tier', toUInt64(hi.item_id)) AS tier,
    hi.purchases AS purchases,
    hi.n_eff AS n_eff,
    hi.C_raw AS C_raw,
    item.C AS C_item,
    {by_hero:UInt8} * dictGetOrDefault('default.wpa_params_dict', 'value', 'k_hero', toFloat64(347.)) AS k,
    ((hi.n_eff * hi.C_raw) + (k * item.C)) / (hi.n_eff + k) AS C,
    hi.n_eff / (hi.n_eff + k) AS own_weight,
    (100 * dictGetOrDefault('default.wpa_params_dict', 'value', 'sigma', toFloat64(0.405))) / sqrt(hi.n_eff + k) AS se,
    dictGetOrDefault('default.wpa_params_dict', 'value', 'u_pp', toFloat64(0.3474)) AS u,
    sqrt((u * u) + pow(1.96 * se, 2)) AS h,
    C - h AS I_lo,
    C + h AS I_hi,
    multiIf(I_lo >= u, 'clearly better', I_lo > 0, 'better', I_hi <= (-u), 'clearly worse', I_hi < 0, 'worse', 'unclear') AS grade
FROM hi
INNER JOIN item ON item.item_id = hi.item_id
ORDER BY
    hero_id ASC,
    C DESC
SETTINGS join_use_nulls = 1;
