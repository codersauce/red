-- Helpers for optional fields in versioned records and UTF-8 text. Lua's
-- string.sub operates on bytes; slice here uses zero-based scalar offsets.
local red = ...
local util = {}

function util.equal(a, b)
    if a == b then
        return true
    end
    if type(a) ~= "table" or type(b) ~= "table" then
        return false
    end
    for k, v in pairs(a) do
        if not util.equal(v, b[k]) then
            return false
        end
    end
    for k in pairs(b) do
        if a[k] == nil then
            return false
        end
    end
    return true
end

function util.copy(t)
    local result = {}
    for k, v in pairs(t) do
        result[k] = v
    end
    return result
end

function util.present(value)
    return value ~= nil and value ~= red.json.null
end

function util.get(record, ...)
    for i = 1, select("#", ...) do
        if type(record) ~= "table" then
            return nil
        end
        record = record[select(i, ...)]
    end
    return record
end

function util.boolean(v, fallback)
    if type(v) == "boolean" then
        return v
    end
    return fallback or false
end

function util.text(v, fallback)
    if type(v) == "string" then
        return v
    end
    return fallback or ""
end

function util.integer(v, fallback)
    if type(v) == "string" then
        v = tonumber(v)
    end
    if type(v) == "number" then
        return math.tointeger(v) or math.floor(v)
    end
    return fallback or 0
end

function util.length(value)
    if type(value) == "string" then
        return utf8.len(value)
    end
    if type(value) ~= "table" then
        return 0
    end
    if #value > 0 then
        return #value
    end
    local size = 0
    for _ in pairs(value) do
        size = size + 1
    end
    return size
end

function util.slice(s, start, finish)
    if type(s) == "table" then
        return table.move(s, start + 1, finish or #s, 1, red.array())
    end
    local length = utf8.len(s)
    if start < 0 then
        start = math.max(0, length + start)
    end
    if finish and finish < 0 then
        finish = math.max(0, length + finish)
    end
    local from = utf8.offset(s, start + 1) or #s + 1
    local to = finish and utf8.offset(s, finish + 1) or #s + 1
    return s:sub(from, to - 1)
end

function util.char_at(s, index)
    return util.slice(s, index, index + 1)
end

function util.starts_with(s, prefix)
    return s:sub(1, #prefix) == prefix
end

function util.ends_with(s, suffix)
    return suffix == "" or s:sub(-#suffix) == suffix
end

function util.strip_prefix(s, prefix)
    if util.starts_with(s, prefix) then
        return s:sub(#prefix + 1)
    end
end

function util.strip_suffix(s, suffix)
    if util.ends_with(s, suffix) then
        return s:sub(1, #s - #suffix)
    end
end

function util.split_once(s, sep)
    local a, b = s:find(sep, 1, true)
    if a then
        return { s:sub(1, a - 1), s:sub(b + 1) }
    end
end

function util.rsplit_once(s, sep)
    local a, b = s:reverse():find(sep:reverse(), 1, true)
    if a then
        return { s:sub(1, #s - b), s:sub(#s - a + 2) }
    end
end

function util.words(s)
    local words = red.array()
    for word in s:gmatch("%S+") do
        words[#words + 1] = word
    end
    return words
end

function util.split(s, sep)
    assert(#sep > 0, "empty separator")
    local list = red.array()
    local start = 1
    while true do
        local i, j = s:find(sep, start, true)
        if not i then
            list[#list + 1] = s:sub(start)
            return list
        end
        list[#list + 1] = s:sub(start, i - 1)
        start = j + 1
    end
end

function util.replace(s, from, to)
    return table.concat(util.split(s, from), to)
end

function util.contains(t, v)
    if type(t) == "string" then
        return t:find(v, 1, true) ~= nil
    end
    for _, item in ipairs(t) do
        if item == v then
            return true
        end
    end
    return false
end

function util.without(t, v)
    local out = red.array()
    for _, item in ipairs(t) do
        if item ~= v then
            out[#out + 1] = item
        end
    end
    return out
end

function util.reversed(t)
    local out = red.array()
    for i = #t, 1, -1 do
        out[#out + 1] = t[i]
    end
    return out
end

function util.append(t, v)
    local out = table.move(t, 1, #t, 1, red.array())
    out[#out + 1] = v
    return out
end

function util.extend(t, other)
    return table.move(other, 1, #other, #t + 1, t)
end

function util.kind(event)
    if type(event) ~= "table" then
        return nil
    end
    return event.type or event.session_update or event.kind or event["$case"]
end

return util
