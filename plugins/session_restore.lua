-- A core recovery or an explicit startup file takes precedence over this
-- plugin's last clean workspace. Rust validates each file during restoration.
local red = require("red")

red.on("editor:ready", function(ctx)
    if ctx.config.get("startup_session_resumed") == true then
        return
    end
    local count = ctx.config.get("startup_file_count")
    if type(count) == "number" and count > 0 then
        return
    end

    local saved = ctx.storage.get("latest")
    if type(saved) ~= "table" then
        return
    end
    if saved.version == 1 then
        saved.panels = { panels = red.array(), focused = red.json.null }
    elseif saved.version ~= 2 then
        return
    end
    local cwd = ctx.config.get("cwd")
    if saved.cwd and saved.cwd ~= "" and cwd and cwd ~= "" and cwd ~= saved.cwd then
        ctx.log("Session restore skipped: saved cwd differs from current cwd")
        return
    end

    local result, err = ctx.editor.restore(saved)
    if err then
        ctx.log(err.message)
        return
    end
    if not result.restored then
        ctx.log("Session restore did not restore files", result.warnings)
    end
    for _, skipped in ipairs(result.skipped_files or {}) do
        ctx.log("Session restore skipped file", skipped.path, skipped.reason)
    end
end)

red.lifecycle("before_exit", function(ctx, snapshot)
    if type(snapshot) ~= "table" then
        return
    end
    local clean = red.array()
    for _, buffer in ipairs(snapshot.buffers or {}) do
        if type(buffer.path) == "string" and buffer.path ~= "" and not buffer.dirty then
            table.insert(clean, buffer)
        end
    end
    snapshot.buffers = clean
    ctx.storage.set("latest", snapshot)
end)
