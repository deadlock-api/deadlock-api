CREATE DICTIONARY default.wpa_draft_dict
(
    `kind` UInt8,
    `h1` UInt8,
    `h2` UInt8,
    `v` Float64
)
PRIMARY KEY kind, h1, h2
SOURCE(CLICKHOUSE(HOST 'localhost' PORT 9000 USER 'api_readonly_user' PASSWORD '[HIDDEN]' DB 'default' QUERY 'WITH hero AS (SELECT h1 AS h, log((sum(w) + 50) / (sum(n) - sum(w) + 50)) AS a FROM default.wpa_draft_daily WHERE kind = 0 AND day >= today() - 30 GROUP BY h1) SELECT toUInt8(0) AS kind, h AS h1, toUInt8(0) AS h2, a AS v FROM hero UNION ALL SELECT p.kind AS kind, p.h1 AS h1, p.h2 AS h2, (log((p.w + 1) / (p.n - p.w + 1)) - x.a + if(p.kind = 1, -y.a, y.a)) * p.n / (p.n + 500.0) AS v FROM (SELECT kind, h1, h2, sum(n) AS n, sum(w) AS w FROM default.wpa_draft_daily WHERE kind IN (1, 2) AND day >= today() - 30 GROUP BY kind, h1, h2) AS p INNER JOIN hero AS x ON x.h = p.h1 INNER JOIN hero AS y ON y.h = p.h2'))
LIFETIME(MIN 3000 MAX 3600)
LAYOUT(COMPLEX_KEY_HASHED());
