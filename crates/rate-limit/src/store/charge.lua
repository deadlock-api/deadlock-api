-- Charges one request against cost-weighted request logs, atomically.
--
-- A log is a sorted set scored by request time in microseconds. Each member is
-- `<total>:<cost>`, where `<total>` is the log's running cost total after the request, kept in
-- `<log>:total` and zero-padded so requests with equal times sort in order. The cost of a window
-- is then the log's total minus the first total in it, plus the first request's own cost: one
-- log(n) lookup however many requests the window holds.
--
-- KEYS: the client's own logs, the logs shared by everyone, then the window logs.
-- ARGV: now, cost, the number of own logs, the number of shared logs, each of those logs'
--       retention in microseconds, then each window's start (exclusive), limit and whether it is
--       shared (1 or 0).
-- Returns each window's cost without this request and its oldest request time (-1 if empty).
local now = tonumber(ARGV[1])
local cost = tonumber(ARGV[2])
local own = tonumber(ARGV[3])
local logs = own + tonumber(ARGV[4])

local function record(i)
    local log = KEYS[i]
    local retention_us = tonumber(ARGV[4 + i])
    local retention_ms = math.max(1, math.ceil(retention_us / 1000))
    -- `%d`: concatenating the number would format it with 14 significant digits.
    redis.call('ZREMRANGEBYSCORE', log, '-inf', string.format('(%d', now - retention_us))
    local total = redis.call('INCRBY', log .. ':total', cost)
    redis.call('ZADD', log, now, string.format('%020d:%d', total, cost))
    redis.call('PEXPIRE', log, retention_ms)
    redis.call('PEXPIRE', log .. ':total', retention_ms)
end

-- Read before recording, so the request is not counted against itself.
local usages = {}
local own_exceeded = false
local shared_exceeded = false
local arg = 5 + logs
for i = logs + 1, #KEYS do
    local log = KEYS[i]
    local start = '(' .. ARGV[arg]
    local limit = tonumber(ARGV[arg + 1])
    local shared = ARGV[arg + 2] == '1'
    arg = arg + 3
    local used, oldest = 0, -1
    local first = redis.call('ZRANGEBYSCORE', log, start, now, 'WITHSCORES', 'LIMIT', 0, 1)
    if #first > 0 then
        local total = tonumber(redis.call('GET', log .. ':total') or 0)
        local first_total, first_cost = string.match(first[1], '^(%d+):(%d+)$')
        used = total - tonumber(first_total) + tonumber(first_cost)
        if used > 0 then
            oldest = tonumber(first[2])
        end
    end
    if used + cost > limit then
        if shared then
            shared_exceeded = true
        else
            own_exceeded = true
        end
    end
    table.insert(usages, used)
    table.insert(usages, oldest)
end

-- A request only the shared windows reject is recorded nowhere.
if own_exceeded or not shared_exceeded then
    for i = 1, own do
        record(i)
    end
end
if not own_exceeded and not shared_exceeded then
    for i = own + 1, logs do
        record(i)
    end
end
return usages
