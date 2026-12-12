-- Invoked by generate.py in a disposable directory after verifying the
-- upstream test script. Only stored inputs and expected results ship in tests.
vim.o.runtimepath = vim.env.VIMRUNTIME
vim.o.more = false
local options = {}
for _, file in ipairs({ "lua/vim/filetype/detect.lua", "lua/vim/filetype.lua" }) do
  local source = table.concat(vim.fn.readfile(vim.env.VIMRUNTIME .. "/" .. file), "\n")
  for key in source:gmatch("vim%.g%.([%w_]+)") do
    if key ~= "ft_ignore_pat" then options[key] = true end
  end
end

local functions = {}
for line, text in ipairs(vim.fn.readfile("../test_filetype.vim")) do
  local name = text:match("^func (Test_[%w_]*)%(")
  if name and (line >= 1250 or line < 59 or name == "Test_emptybuf_ftdetect") then
    functions[#functions + 1] = name
  end
end

local root = vim.fn.getcwd() .. "/"
local scenarios = {}
local running
-- Some tests set or unset a preference between opening and unloading.
local prefs = {}
vim.api.nvim_create_autocmd({ "BufReadPre", "BufNewFile" }, {
  callback = function(ev)
    local globals
    for key in pairs(options) do
      if vim.g[key] ~= nil then
        globals = globals or {}
        globals[key] = vim.g[key]
      end
    end
    prefs[ev.buf] = globals
  end,
})
vim.api.nvim_create_autocmd("BufUnload", {
  callback = function(ev)
    local path = vim.api.nvim_buf_get_name(ev.buf)
    if path == "" then return end
    assert(vim.startswith(path, root), path)
    local row = {
      test = running, path = path:sub(#root + 1),
      text = table.concat(vim.api.nvim_buf_get_lines(ev.buf, 0, -1, false), "\n"),
      ft = vim.bo[ev.buf].filetype,
    }
    row.globals = prefs[ev.buf]
    for _, key in ipairs({ "asmsyntax", "make_flavor", "modula2" }) do
      if vim.b[ev.buf][key] ~= nil then
        row.metadata = row.metadata or {}
        row.metadata[key] = vim.b[ev.buf][key]
      end
    end
    if running == "Test_haredoc_file" then
      row.hare_depth = vim.fn.filereadable("foo/quux.ha") == 1 and 1
        or vim.fn.filereadable("foo/bar/baz.ha") == 1 and 2 or nil
    end
    if path:match("%.m4$") and vim.fn.filereadable("configure.ac") == 1 then
      row.autoconf = true
    end
    scenarios[#scenarios + 1] = row
  end,
})

vim.cmd.source("../test_filetype.vim")
for _, name in ipairs(functions) do
  running = name
  vim.cmd("silent call " .. name .. "()")
end
assert(#vim.v.errors == 0, vim.inspect(vim.v.errors))
assert(#functions == 71 and #scenarios == 313)
vim.fn.writefile({ vim.json.encode(scenarios) }, "../scenarios.json")
