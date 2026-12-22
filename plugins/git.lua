-- Full-screen Git workspace, gutter signs, hunk actions, and repository operation UI.
--
-- All Git commands run through the plugin process permission boundary without a shell.
-- Destructive or history-changing actions pass through explicit confirmation, operation
-- responses are correlated by plugin-owned process state, and unsaved-buffer hunk work
-- uses editor text rather than assuming disk is authoritative. Deactivation cancels
-- watchers, processes, timers, panels, workspace state, and gutter namespaces.
-- Menu items carry their flow context; prompts and confirmations use the native input and
-- confirmation dialogs, whose owner-scoped callbacks read the pending flow from state.
-- Status refreshes never replace an in-flight scan. Polls start after completion,
-- while explicit refreshes coalesce into one follow-up and idle work backs off.
local red = require("red")
local M = require("controller")
M.program = "git"

require("refresh")
require("signs")
require("dashboard")
require("detail")
require("operations")
require("push")
require("menus")
require("repository")
require("commit_view")
require("range")
require("commit")
require("hunks")

red.state = M.initial_state()
