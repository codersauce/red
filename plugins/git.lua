-- Full-screen Git workspace, gutter signs, hunk actions, and repository operation UI.
--
-- All Git commands run through the plugin process permission boundary without a shell.
-- Destructive or history-changing actions pass through explicit confirmation, operation
-- responses are correlated by plugin-owned process state, and unsaved-buffer hunk work
-- uses editor text rather than assuming disk is authoritative. Deactivation cancels
-- watchers, processes, timers, panels, workspace state, and gutter namespaces.
-- Picker callbacks are owner-scoped: each menu item carries its flow context, while the
-- active prompt handle is retained only so query changes update the correct picker.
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
