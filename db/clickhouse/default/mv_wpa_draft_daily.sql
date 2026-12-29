CREATE MATERIALIZED VIEW default.mv_wpa_draft_daily TO default.wpa_draft_daily
(
    `day` Date,
    `kind` UInt8,
    `h1` UInt8,
    `h2` UInt8,
    `n` Int64,
    `w` Int64
)
AS SELECT
    day,
    k.1 AS kind,
    k.2 AS h1,
    k.3 AS h2,
    toInt64(count()) AS n,
    toInt64(sum(k.4)) AS w
FROM
(
    SELECT
        toDate(start_time, 'UTC') AS day,
        team0_won,
        arrayDistinct(arrayZip(p_account, p_hero, p_team)) AS dlu,
        arrayMap(x -> (x.2), arrayFilter(x -> ((x.3) = 0), dlu)) AS dh0,
        arrayMap(x -> (x.2), arrayFilter(x -> ((x.3) = 1), dlu)) AS dh1,
        (length(dh0) = 6) AND (length(dh1) = 6) AS dok
    FROM default.wpa_match_batch
    WHERE valid = 1
)
ARRAY JOIN arrayConcat(arrayMap(h -> (toUInt8(0), h, toUInt8(0), toUInt8(team0_won)), dh0), arrayMap(h -> (toUInt8(0), h, toUInt8(0), toUInt8(1 - team0_won)), dh1), arrayFlatten(arrayMap(i -> arrayMap(j -> (toUInt8(1), least(dh0[i], dh0[j]), greatest(dh0[i], dh0[j]), toUInt8(team0_won)), range(i + 1, 7)), range(1, 7))), arrayFlatten(arrayMap(i -> arrayMap(j -> (toUInt8(1), least(dh1[i], dh1[j]), greatest(dh1[i], dh1[j]), toUInt8(1 - team0_won)), range(i + 1, 7)), range(1, 7))), arrayFlatten(arrayMap(a -> arrayMap(b -> (toUInt8(2), a, b, toUInt8(team0_won)), dh1), dh0)), arrayFlatten(arrayMap(a -> arrayMap(b -> (toUInt8(2), a, b, toUInt8(1 - team0_won)), dh0), dh1))) AS k
WHERE dok
GROUP BY
    day,
    kind,
    h1,
    h2;
