-- This closure is private to one plugin generation. Yielding a host operation
-- transfers control to Red; only the host can resume the waiting thread.
local yield = coroutine.yield
local red = {}
local declarations = { commands = {}, events = {}, config = {}, lifecycle = {}, tests = {} }
local loading = true

local function declare(kind, name, fn)
    assert(loading, "declare " .. kind .. " while loading the plugin")
    assert(type(name) == "string", kind .. " requires a name")
    assert(type(fn) == "function", kind .. " requires a function")
    local list = declarations[kind]
    list[#list + 1] = { name = name, run = fn }
end

function red.command(spec)
    assert(loading, "declare commands while loading the plugin")
    assert(
        type(spec) == "table" and type(spec.run) == "function",
        "red.command requires a run function"
    )
    table.insert(declarations.commands, spec)
end

-- Static and dynamic listeners share the same (ctx, event) signature.
function red.on(event, fn)
    if loading then
        declare("events", event, fn)
    else
        return yield("listen", event, fn)
    end
end

function red.lifecycle(name, fn)
    declare("lifecycle", name, fn)
end

function red.configure(key, fn)
    if type(key) == "function" then
        fn, key = key, ""
    end
    declare("config", key, fn)
end

function red.test(name, fn)
    declare("tests", name, fn)
end

local function bind(alias, kind, name)
    local group, field = alias:match("^([%w_]+)%.([%w_]+)$")
    red[group] = red[group] or {}
    local module = red[group]
    assert(module[field] == nil, "duplicate binding " .. alias)
    if kind == "request" then
        module[field] = function(...)
            local n = select("#", ...)
            if n > 0 and type(select(n, ...)) == "function" then
                return yield("start", name, ...)
            end
            local value, err = yield("request", name, ...)
            if err then
                return nil, err
            end
            if type(value) == "table" and value.ok == false then
                return nil,
                    {
                        code = value.code or "host_error",
                        message = value.message or value.error or name .. " failed",
                        result = value,
                    }
            end
            return value
        end
    else
        module[field] = function(...)
            return yield(kind, name, ...)
        end
    end
end

local function finish()
    function red.buffers.list()
        local info, err = red.editor.info()
        if info then
            return info.buffers
        end
        return nil, err
    end

    function red.ui.pick(items, options)
        options = options or {}
        local rows = red.array()
        for i, item in ipairs(items) do
            local label = item
            if type(item) == "table" then
                label = item[options.label or "label"]
            end
            assert(type(label) == "string", "ui.pick needs a string label for item " .. i)
            rows[i] = { id = tostring(i), label = label }
        end
        local chosen, err = yield("pick", "OpenPicker", options.title or "Choose", rows, {})
        if chosen then
            return items[tonumber(chosen.id)]
        end
        return nil, err
    end

    function red.ui.picker(spec)
        local id = red.ui.open_picker(spec.title, spec.items, spec.options or {}, {
            selected = spec.selected,
            cancelled = spec.cancelled,
            action = spec.action,
            changed = spec.changed,
            query = spec.query,
        })
        return {
            close = function()
                red.ui.close_picker(id)
            end,
            items = function(_, items)
                red.ui.update_picker_items(id, items)
            end,
            status = function(_, text)
                red.ui.update_picker_status(id, text)
            end,
            busy = function(_, busy)
                red.ui.update_picker_busy(id, busy)
            end,
            select = function(_, key)
                red.ui.update_picker_selection(id, key)
            end,
        }
    end

    function red.ui.panel(id, config)
        red.ui.create_text_panel(id, config)
        return {
            close = function()
                red.ui.close_panel(id)
            end,
            focus = function()
                red.ui.focus_panel(id)
            end,
            update = function(_, blocks)
                red.ui.update_text_panel(id, blocks)
            end,
            append = function(_, block, text)
                red.ui.append_text_panel(id, block, text)
            end,
        }
    end

    function red.process.stream(options, fn)
        local id = red.process.spawn(options)
        red.on("process:" .. id, fn)
        return {
            id = id,
            stop = function()
                red.process.kill(id)
            end,
        }
    end

    function red.workspace.watch_directory(options, fn)
        local id = yield("watch_id", "watch_id")
        red.workspace.watch(
            options.path,
            id,
            options.recursive or false,
            options.interval_ms or 250
        )
        red.on("filesystem:changed:" .. id, fn)
        return {
            id = id,
            close = function()
                red.workspace.unwatch(id)
            end,
        }
    end

    function red.ui.input(options)
        return yield("input", "OpenInput", options.title, options.initial or "")
    end

    function red.ui.confirm(options)
        -- The host reads dialog options after the handler slot, which stays empty here.
        local dialog = { destructive = options.destructive == true }
        local choice = yield("confirm", "OpenConfirm", options.title, options.message, nil, dialog)
        return choice ~= nil
    end

    function red.storage.get(key)
        local response, err = red.storage.read(key)
        if response then
            return response.value
        end
        return nil, err
    end

    function red.config.get(key)
        local response, err = red.config.read(key)
        if response then
            return response.value
        end
        return nil, err
    end

    local deferred = {}
    local listening = false
    function red.time.debounce(key, delay_ms, fn)
        assert(type(fn) == "function", "debounce needs a function")
        if not listening then
            red.on("timeout:callback", function(ctx, event)
                for name, entry in pairs(deferred) do
                    if entry.id == event.timer_id then
                        deferred[name] = nil
                        return entry.run(ctx)
                    end
                end
            end)
            listening = true
        end
        if deferred[key] then
            red.time.cancel_timeout(deferred[key].id)
        end
        deferred[key] = { id = red.time.set_timeout(delay_ms), run = fn }
    end

    red.tasks = {}
    function red.tasks.latest(key, fn)
        yield("latest", key)
        return fn(red)
    end

    function red.log(...)
        yield("helper", "log", ...)
    end
end

return red, declarations, bind, finish, function()
    loading = false
end
