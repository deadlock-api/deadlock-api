CREATE VIEW default.wpa_c_owned
AS WITH
    fo AS
    (
        SELECT
            multiIf({bucket:UInt8} = 2, toUInt32(if(rank < 0, 0, rank * 10)), {bucket:UInt8} = 3, toUInt32(toDateTime(day, 'UTC')), {bucket:UInt8} = 4, toUInt32(toDateTime(toStartOfWeek(day), 'UTC')), {bucket:UInt8} = 5, toUInt32(toDateTime(toStartOfMonth(day), 'UTC')), toUInt32(0)) AS pb,
            tier,
            hero_id,
            tb,
            wpbin,
            item_id,
            if(({half_life:Float64} > 0) AND ({bucket:UInt8} NOT IN (3, 4, 5)), exp2((-dateDiff('day', day, {d_to:Date})) / {half_life:Float64}), 1.) AS wt,
            n * wt AS nw,
            w * wt AS ww,
            (n * wt) * wt AS nww,
            n AS nr,
            m0 * wt AS m0,
            m1 * wt AS m1
        FROM
        (
            SELECT
                *,
                intDiv(tb5, 2) AS tb
            FROM default.wpa_counts_owned
            WHERE (owned_id = {owned:UInt32}) AND ((day >= {d_from:Date}) AND (day <= {d_to:Date})) AND ((rank >= {rank_lo:Int8}) AND (rank <= {rank_hi:Int8})) AND (empty({heroes:Array(UInt8)}) OR has({heroes:Array(UInt8)}, hero_id)) AND ((tb5 * 5) >= {min_from:UInt16}) AND ((tb5 * 5) < {min_to:UInt16})
        )
    ),
    go AS
    (
        SELECT
            pb,
            tier,
            hero_id,
            tb,
            wpbin,
            item_id,
            sum(nw) AS n,
            sum(ww) AS w,
            sum(nww) AS nn,
            sum(nr) AS nr,
            sum(m0) AS m0,
            sum(m1) AS m1
        FROM fo
        GROUP BY
            pb,
            tier,
            hero_id,
            tb,
            wpbin,
            item_id
        HAVING n > 0
    ),
    so AS
    (
        SELECT
            pb,
            hero_id,
            tb,
            wpbin,
            item_id,
            n,
            w,
            nn,
            nr,
            (sum(w) OVER c0 - sum(w) OVER i0) / (sum(n) OVER c0 - sum(n) OVER i0) AS b0,
            (sum(m0) OVER c0 - sum(m0) OVER i0) >= 30 AS ok0,
            (sum(w) OVER c1 - sum(w) OVER i1) / (sum(n) OVER c1 - sum(n) OVER i1) AS b1,
            (sum(m1) OVER c1 - sum(m1) OVER i1) >= 30 AS ok1,
            multiIf(ok0, b0, ok1, b1, NULL) AS baseline
        FROM go
        WINDOW
            c0 AS (PARTITION BY pb, tier, hero_id, tb, wpbin),
            i0 AS (PARTITION BY pb, tier, hero_id, tb, wpbin, item_id),
            c1 AS (PARTITION BY pb, tier, tb, wpbin),
            i1 AS (PARTITION BY pb, tier, tb, wpbin, item_id)
    ),
    hio AS
    (
        SELECT
            pb,
            multiIf({bucket:UInt8} = 1, toUInt32(hero_id), {bucket:UInt8} = 6, toUInt32(tb * 10), {bucket:UInt8} = 7, toUInt32(wpbin * 10), pb) AS bucket,
            item_id,
            sum(nr) AS purchases,
            sum(n) AS sn,
            sum(nn) AS snn,
            sum(w - (n * baseline)) AS sd
        FROM so
        WHERE baseline IS NOT NULL
        GROUP BY
            pb,
            bucket,
            item_id
    ),
    fa AS
    (
        SELECT
            multiIf({bucket:UInt8} = 2, toUInt32(if(rank < 0, 0, rank * 10)), {bucket:UInt8} = 3, toUInt32(toDateTime(day, 'UTC')), {bucket:UInt8} = 4, toUInt32(toDateTime(toStartOfWeek(day), 'UTC')), {bucket:UInt8} = 5, toUInt32(toDateTime(toStartOfMonth(day), 'UTC')), toUInt32(0)) AS pb,
            tier,
            hero_id,
            tb,
            wpbin,
            item_id,
            if(({half_life:Float64} > 0) AND ({bucket:UInt8} NOT IN (3, 4, 5)), exp2((-dateDiff('day', day, {d_to:Date})) / {half_life:Float64}), 1.) AS wt,
            n * wt AS nw,
            w * wt AS ww,
            (n * wt) * wt AS nww,
            n AS nr,
            m2 * wt AS m0,
            m3 * wt AS m1
        FROM
        (
            SELECT
                *,
                intDiv(tb5, 2) AS tb
            FROM default.wpa_counts
            WHERE ((day >= {d_from:Date}) AND (day <= {d_to:Date})) AND ((rank >= {rank_lo:Int8}) AND (rank <= {rank_hi:Int8})) AND (empty({heroes:Array(UInt8)}) OR has({heroes:Array(UInt8)}, hero_id)) AND ((tb5 * 5) >= {min_from:UInt16}) AND ((tb5 * 5) < {min_to:UInt16})
        )
    ),
    ga AS
    (
        SELECT
            pb,
            tier,
            hero_id,
            tb,
            wpbin,
            item_id,
            sum(nw) AS n,
            sum(ww) AS w,
            sum(nww) AS nn,
            sum(nr) AS nr,
            sum(m0) AS m0,
            sum(m1) AS m1
        FROM fa
        GROUP BY
            pb,
            tier,
            hero_id,
            tb,
            wpbin,
            item_id
        HAVING n > 0
    ),
    sa AS
    (
        SELECT
            pb,
            hero_id,
            tb,
            wpbin,
            item_id,
            n,
            w,
            nn,
            nr,
            (sum(w) OVER c0 - sum(w) OVER i0) / (sum(n) OVER c0 - sum(n) OVER i0) AS b0,
            (sum(m0) OVER c0 - sum(m0) OVER i0) >= 30 AS ok0,
            (sum(w) OVER c1 - sum(w) OVER i1) / (sum(n) OVER c1 - sum(n) OVER i1) AS b1,
            (sum(m1) OVER c1 - sum(m1) OVER i1) >= 30 AS ok1,
            multiIf(ok0, b0, ok1, b1, NULL) AS baseline
        FROM ga
        WINDOW
            c0 AS (PARTITION BY pb, tier, hero_id, tb, wpbin),
            i0 AS (PARTITION BY pb, tier, hero_id, tb, wpbin, item_id),
            c1 AS (PARTITION BY pb, tier, tb, wpbin),
            i1 AS (PARTITION BY pb, tier, tb, wpbin, item_id)
    ),
    hia AS
    (
        SELECT
            pb,
            multiIf({bucket:UInt8} = 1, toUInt32(hero_id), {bucket:UInt8} = 6, toUInt32(tb * 10), {bucket:UInt8} = 7, toUInt32(wpbin * 10), pb) AS bucket,
            item_id,
            sum(nr) AS purchases,
            sum(n) AS sn,
            sum(nn) AS snn,
            sum(w - (n * baseline)) AS sd
        FROM sa
        WHERE baseline IS NOT NULL
        GROUP BY
            pb,
            bucket,
            item_id
    )
SELECT
    o.bucket AS bucket,
    o.item_id AS item_id,
    dictGet('default.upgrade_items_dict', 'name', toUInt64(o.item_id)) AS name,
    dictGet('default.upgrade_items_dict', 'tier', toUInt64(o.item_id)) AS tier,
    o.purchases AS purchases,
    pow(o.sn, 2) / o.snn AS n_eff,
    (100 * o.sd) / o.sn AS C_raw,
    (100 * a.sd) / a.sn AS C_all,
    dictGetOrDefault('default.wpa_params_dict', 'value', 'k_owned', toFloat64(2650.)) AS k,
    ((n_eff * C_raw) + (k * C_all)) / (n_eff + k) AS C,
    n_eff / (n_eff + k) AS own_weight,
    (100 * dictGetOrDefault('default.wpa_params_dict', 'value', 'sigma', toFloat64(0.405))) / sqrt(n_eff + k) AS se,
    dictGetOrDefault('default.wpa_params_dict', 'value', 'u_pp', toFloat64(0.3474)) AS u,
    sqrt((u * u) + pow(1.96 * se, 2)) AS h,
    C - h AS I_lo,
    C + h AS I_hi,
    multiIf(I_lo >= u, 'clearly better', I_lo > 0, 'better', I_hi <= (-u), 'clearly worse', I_hi < 0, 'worse', 'unclear') AS grade
FROM hio AS o
INNER JOIN hia AS a ON (a.pb = o.pb) AND (a.bucket = o.bucket) AND (a.item_id = o.item_id)
ORDER BY
    bucket ASC,
    C DESC
SETTINGS join_use_nulls = 1;
