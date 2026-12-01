CREATE DICTIONARY default.wpa_params_dict
(
    `name` String,
    `value` Float64
)
PRIMARY KEY name
SOURCE(CLICKHOUSE(HOST 'localhost' PORT 9000 USER 'api_readonly_user' PASSWORD '[HIDDEN]' DB 'default' QUERY 'SELECT name, argMax(value, updated_at) AS value FROM default.wpa_params GROUP BY name'))
LIFETIME(MIN 300 MAX 600)
LAYOUT(COMPLEX_KEY_HASHED());
