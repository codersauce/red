-- Inspect an installed, pinned Neovim runtime in a clean process. This script
-- is only used by generate.py. Never evaluate config from the user's runtime.
local registry = vim.filetype.inspect()
local detect = require("vim.filetype.detect")
local function upvalues(fn)
  local values = {}
  for i = 1, 100 do
    local name, value = debug.getupvalue(fn, i)
    if not name then break end
    values[name] = value
  end
  return values
end

local content = upvalues(detect.match_contents)
registry.hashbang = upvalues(content.match_from_hashbang).patterns_hashbang
registry.text = upvalues(content.match_from_text).patterns_text

local function action(fn)
  if type(fn) == "string" then return { id = fn } end
  if type(fn) == "table" then
    local result = action(fn[1])
    for key, value in pairs(fn[2]) do
      result[key] = key == "priority" and tostring(value) or value
    end
    return result
  end
  local line = debug.getinfo(fn, "S").linedefined
  local up = upvalues(fn)
  if line == 166 then return { handler = up.k } end
  if line == 24 then
    local wrapped = action(up.ft)
    wrapped.guard = true
    return wrapped
  end
  if line == 177 then return { alternatives = vim.tbl_map(action, up.candidates) } end
  if line == 205 then return { first = up.pat, yes = up.a, no = up.b } end
  return { inline = line }
end

-- The registry is a Lua hash table. Use the syntax tree to recover declaration
-- order and source locations. Keys are literals except for the mutt repetitions.
local result = {}
local function read_tables(path, groups)
  local source = table.concat(vim.fn.readfile(vim.env.VIMRUNTIME .. "/lua/vim/" .. path), "\n")
  local root = vim.treesitter.get_string_parser(source, "lua"):parse()[1]:root()
  assert(not root:has_error())
  local function text(node) return vim.treesitter.get_node_text(node, source) end

  local function extract(group, node, parent)
    local index = 0
    for field in node:iter_children() do
      if field:type() == "field" then
        local name = field:field("name")[1]
        local key
        if not name then
          index = index + 1
          key = index
        elseif name:type() == "identifier" then
          key = text(name)
        else
          local literal = assert(loadstring("return " .. text(name)))
          key = setfenv(literal, { string = { rep = string.rep } })()
        end
        if group == "pattern" and not parent then
          extract(group, field:field("value")[1], key)
        else
          local map = parent and registry[group][parent] or registry[group]
          local value = action(assert(map[key]))
          map[key] = nil
          result[#result + 1] = {
            group = group, parent = parent, key = key,
            action = value, line = field:start() + 1,
          }
        end
      end
    end
  end

  for decl in root:iter_children() do
    if decl:type() == "variable_declaration" then
      local group = groups[text(decl):match("^local ([%w_]+) = ")]
      if group then extract(group, decl:named_child(0):named_child(1):named_child(0)) end
    end
  end
end

read_tables("filetype.lua", { extension = "extension", filename = "filename", pattern = "pattern" })
read_tables("filetype/detect.lua", { patterns_hashbang = "hashbang", patterns_text = "text" })
for _, entries in pairs(registry.pattern) do assert(next(entries) == nil) end
registry.pattern = nil
for _, entries in pairs(registry) do assert(next(entries) == nil) end
io.write(vim.json.encode(result))
