CREATE DICTIONARY default.wpa_edges_dict
(
    `tb` UInt64,
    `nw` Array(Float64),
    `hd` Array(Float64)
)
PRIMARY KEY tb
SOURCE(CLICKHOUSE(HOST 'localhost' PORT 9000 USER 'api_readonly_user' PASSWORD '[HIDDEN]' DB 'default' QUERY 'SELECT toUInt64(tb) AS tb, nw, hd FROM default.wpa_edges FINAL'))
LIFETIME(MIN 300 MAX 600)
LAYOUT(HASHED());
