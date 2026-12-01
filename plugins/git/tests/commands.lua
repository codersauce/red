local red = require("red")
local util = red.util
local M = require("commands")

red.test("builds_explicit_apply_modes", function()
    assert(table.concat(M.apply_hunk_args("stage"), " ") == "apply --cached --unidiff-zero -")
    assert(
        table.concat(M.apply_hunk_args("unstage"), " ")
            == "apply --cached --reverse --unidiff-zero -"
    )
    assert(table.concat(M.apply_hunk_args("reset"), " ") == "apply --reverse --unidiff-zero -")
    assert((#M.apply_hunk_args("unknown") == 0))
end)

red.test("builds_bounded_noninteractive_status_and_diff_commands", function()
    assert(
        table.concat(M.status_args(), " ")
            == "status --porcelain=v2 --branch --show-stash -z --untracked-files=all"
    )
    assert(
        table.concat(M.sign_diff_args(false, { "src/a.rs" }), " ")
            == "-c core.quotePath=false diff --no-ext-diff --no-prefix --unified=0 -- src/a.rs"
    )
    assert(
        table.concat(M.sign_diff_args(true, { "src/a.rs", "src/b.rs" }), " ")
            == "-c core.quotePath=false diff --cached --no-ext-diff --no-prefix --unified=0 -- src/a.rs src/b.rs"
    )
    assert(
        table.concat(M.detail_diff_args("staged", "src/a.rs"), " ")
            == "diff --cached --no-ext-diff --color=never -- src/a.rs"
    )
    assert(
        table.concat(M.detail_diff_args("unstaged", "src/a.rs"), " ")
            == "diff --no-ext-diff --color=never -- src/a.rs"
    )
    assert(
        table.concat(M.detail_diff_args("untracked", "src/new file.rs"), " ")
            == "diff --no-index --no-ext-diff --color=never --src-prefix=a/ --dst-prefix=b/ -- /dev/null src/new file.rs"
    )
end)

red.test("builds_navigation_selection_and_commit_modes_explicitly", function()
    assert(
        table.concat(M.hunk_diff_args("next", "src/a.rs"), " ")
            == "diff --no-ext-diff --unified=0 -- src/a.rs"
    )
    assert(
        table.concat(M.hunk_diff_args("unstage", "src/a.rs"), " ")
            == "diff --cached --no-ext-diff --unified=3 -- src/a.rs"
    )
    assert(table.concat(M.commit_args("create"), " ") == "commit --cleanup=strip -F -")
    assert(table.concat(M.commit_args("amend"), " ") == "commit --amend --cleanup=strip -F -")
    assert(table.concat(M.commit_args("--amend"), " ") == "commit --amend --no-edit")
    assert(
        table.concat(M.commit_history_args(20), " ") == "log --no-merges -n 20 --format=%H%n%B%x1e"
    )
    assert(
        table.concat(M.commit_history_args(100), " ") == "log --no-merges -n 50 --format=%H%n%B%x1e"
    )
end)
