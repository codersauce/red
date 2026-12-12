-- Run with a clean, disposable Neovim process. See RESEARCH.md.
local version = vim.version()
assert(version.major == 0 and version.minor == 12 and version.patch == 6,
  "The reference results require Neovim 0.12.6")

local probes = vim.fn.readfile("docs/filetype-detection/probes.jsonl")
local fields = {
  "asmsyntax", "docbk_type", "docbk_ver", "fvwm_version", "is_bash",
  "is_kornshell", "is_sh", "make_flavor", "modula2", "mp_metafun",
  "ptcap_type", "xf86conf_xfree86_version",
}

-- Names in the corpus are inputs to the matcher. Never open them.
local base = vim.fn.tempname()
vim.fn.mkdir(base, "p")
vim.api.nvim_set_current_dir(base)
for _, key in ipairs({ "HOME", "XDG_CONFIG_HOME", "GNUPGHOME" }) do
  vim.env[key] = base .. "/" .. key
end
vim.o.shell = "sh"

local function check(probe)
  local name = probe.path:gsub("%${(%u[%u_]*)}", function(key)
    return assert(vim.env[key])
  end)
  local buf = vim.api.nvim_get_current_buf()
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, vim.split(probe.text, "\n", { plain = true }))
  local ft, on_detect, fallback = vim.filetype.match({ buf = buf, filename = name })
  if on_detect then
    on_detect(buf)
  end
  local metadata = vim.empty_dict()
  for _, key in ipairs(fields) do
    metadata[key] = vim.b[buf][key]
  end
  local matches = (ft == nil and #probe.neovim == 0) or vim.tbl_contains(probe.neovim, ft)
  if not matches or (fallback == true) ~= probe.fallback or not vim.deep_equal(metadata, probe.metadata) then
    error(("Probe %d (%s) returned %s"):format(probe.probe, name, vim.inspect({
      filetype = ft, fallback = fallback == true, metadata = metadata,
    })))
  end
end

for index, line in ipairs(probes) do
  local probe = vim.json.decode(line)
  assert(probe.probe == index, "Unexpected probe number")
  local buf = vim.api.nvim_create_buf(false, true)
  local previous = {}
  for key, value in pairs(probe.globals or {}) do
    previous[key] = vim.g[key]
    vim.g[key] = value
  end
  local term = vim.env.TERM
  if probe.env then
    vim.env.TERM = probe.env.TERM
  end
  vim.api.nvim_buf_call(buf, function() check(probe) end)
  vim.api.nvim_buf_delete(buf, { force = true })
  for key in pairs(probe.globals or {}) do
    vim.g[key] = previous[key]
  end
  vim.env.TERM = term
end

assert(#probes == 601, "Incomplete probe set")
print(("%d Neovim filetype probes passed"):format(#probes))
