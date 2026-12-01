local red = require("red")
local util = red.util
local M = require("patch")

red.test("parses_multi_file_hunks_and_matches_renamed_destination_buffers", function()
    local text =
        "diff --git tracked.rs tracked.rs\n--- tracked.rs\n+++ tracked.rs\n@@ -2,2 +2,3 @@\n-old\n+new\n+extra\n context\ndiff --git old name.rs new name.rs\n--- old name.rs\n+++ new name.rs\n@@ -8 +8 @@\n-before\n+after"
    local hunks = M.sign_hunks(
        text,
        { { path = "tracked.rs", buffer_index = 4 }, { path = "new name.rs", buffer_index = 8 } }
    )
    assert(util.length(hunks) == 2)
    assert(hunks[1].buffer_index == 4)
    assert(hunks[1].old_start == 2)
    assert(hunks[1].old_count == 2)
    assert(hunks[1].new_count == 3)
    assert(hunks[2].buffer_index == 8)
end)

red.test("renders_structured_detail_and_selects_one_dashboard_line", function()
    local text =
        "diff --git a/tracked.rs b/tracked.rs\n--- a/tracked.rs\n+++ b/tracked.rs\n@@ -1,3 +1,3 @@\n-one\n+ONE\n two\n-three\n+THREE\n\\ No newline at end of file"
    local document = M.detail_document(text, "tracked.rs", "unstaged")
    assert(util.length(document.lines) == 10)
    assert(document.lines[4].kind == "hunk")
    assert(document.lines[5].kind == "removed")
    assert(document.lines[6].kind == "added")
    assert(document.lines[6].data.patch_index == 5)
    local selected = M.dashboard_range(text, 4, 5)
    assert(util.contains(selected, "-one\n+ONE"))
    assert(not util.contains(selected, "-three"))
    assert(not util.contains(selected, "+THREE"))
end)

red.test("selects_editor_hunks_and_preserves_unselected_removed_context", function()
    local text =
        "diff --git a/tracked.rs b/tracked.rs\n--- a/tracked.rs\n+++ b/tracked.rs\n@@ -1,3 +1,3 @@\n-one\n+ONE\n two\n-three\n+THREE\n@@ -8 +8 @@\n-old\n+new"
    local starts = M.hunk_starts(text)
    assert(util.length(starts) == 2)
    assert(starts[1] == 0)
    assert(starts[2] == 7)
    assert(util.contains(M.editor_hunk(text, 7), "-old\n+new"))
    local selected = M.editor_range(text, 0, 0)
    assert(util.contains(selected, "-one\n+ONE"))
    assert(util.contains(selected, " three"))
    assert(not util.contains(selected, "+THREE"))
end)

red.test("normalizes_unsaved_patch_paths_without_rewriting_content", function()
    local text =
        "diff --git /private/tmp/file -\n--- /private/tmp/file\n+++ -\n@@ -1 +1 @@\n-before\n+after\n"
    local normalized = M.normalize_unsaved(text, "src/file.rs")
    assert(util.contains(normalized, "diff --git a/src/file.rs b/src/file.rs"))
    assert(util.contains(normalized, "--- a/src/file.rs"))
    assert(util.contains(normalized, "+++ b/src/file.rs"))
    assert(util.contains(normalized, "-before\n+after\n"))
end)

red.test("saturates_pathological_diff_range_values", function()
    local text =
        "diff --git a.rs a.rs\n@@ -999999999999999999999,999999999999999999999 +999999999999999999999,999999999999999999999 @@\n-one\n-two\n+ONE\n+TWO"
    local hunks = M.sign_hunks(text, { { path = "a.rs", buffer_index = 1 } })
    assert(util.length(hunks) == 1)
    assert(hunks[1].old_start == 2147483647)
    assert(hunks[1].old_count == 2147483647)
    assert(hunks[1].new_start == 2147483647)
    assert(hunks[1].new_count == 2147483647)
    local document = M.detail_document(text, "a.rs", "unstaged")
    assert(document.lines[3].old_line == 2147483647)
    assert(document.lines[4].old_line == 2147483647)
    assert(document.lines[5].new_line == 2147483647)
    assert(document.lines[6].new_line == 2147483647)
    assert(util.contains(M.editor_hunk(text, 2147483647), "-one\n-two\n+ONE\n+TWO"))
end)
