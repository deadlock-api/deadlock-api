CREATE DICTIONARY default.upgrade_items_dict
(
    `id` UInt64,
    `name` String,
    `type` UInt8,
    `tier` UInt8,
    `cost` UInt16,
    `slot_type` UInt8,
    `components` Array(UInt32)
)
PRIMARY KEY id
SOURCE(CLICKHOUSE(HOST 'localhost' PORT 9000 USER 'api_readonly_user' PASSWORD '[HIDDEN]' DB 'default' QUERY 'SELECT i.id AS id, i.name AS name, CAST(i.type AS UInt8) AS type, i.tier AS tier, i.cost AS cost, CAST(i.slot_type AS Nullable(UInt8)) AS slot_type, i.components AS components FROM items AS i FINAL WHERE i.type = \'upgrade\''))
LIFETIME(MIN 600 MAX 900)
LAYOUT(HASHED());
