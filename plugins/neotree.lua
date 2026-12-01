-- Watched project tree panel with Neo-tree-style filesystem actions.
--
-- Directory listings are complete authoritative snapshots supplied by Rust.
-- Reveal walks one path segment at a time, watchers follow the displayed root, and row
-- IDs are normalized project-relative paths. All mutations are performed by Red's
-- workspace-confined filesystem host API.
local red = require("red")
local M = require("controller")

require("panel")
require("search")
require("files")
require("navigation")

red.state = M.initial_state()
