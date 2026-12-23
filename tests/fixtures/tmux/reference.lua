-- Run in this directory with Neovim 0.12.6:
-- nvim --headless --clean -n -i NONE tmux.conf '+luafile reference.lua' +qa
assert(vim.bo.syntax == 'tmux')
vim.cmd('syntax sync fromstart')
local out = {}
for row, line in ipairs(vim.api.nvim_buf_get_lines(0, 0, -1, false)) do
  local prev, start = '', 0
  for byte = 0, #line do
    local group = byte < #line and vim.fn.synIDattr(vim.fn.synID(row, byte + 1, 1), 'name') or ''
    if group ~= prev then
      if prev ~= '' and prev ~= 'tmuxAssignment' and prev ~= 'tmuxColour' then
        out[#out + 1] = ('%d %d %d %s'):format(row, start, byte, prev:sub(5))
      end
      prev, start = group, byte
    end
  end
end
vim.fn.writefile(out, 'expected.txt')
