-- Bundled Agent conversation, follow, permission, and attributed-history interface.
--
-- Rust owns process and thread lifecycle, dynamic tools, live editor changes, saving,
-- and recovery. This plugin owns only presentation and session-scoped UI state. Event
-- handlers ignore foreign session IDs, queued prompts remain FIFO, and deactivate closes
-- plugin UI resources without claiming that an active Codex process survived recovery.
local red = require("red")
local M = require("controller")

require("models")
require("sessions")
require("pane")
require("activity")
require("turns")
require("recovery")
require("transcript")
require("history")
require("permissions")

red.state = M.initial_state()
