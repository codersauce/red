local red = require("red")

red.test("only the latest model draft reaches the dialog", function(t)
    local state = t:run {
        command = "SuggestMessage",
        args = { diff = "+first" },
        defer = { "agent.generate_commit_message" },
        steps = {
            { command = "SuggestMessage", args = { diff = "+second" } },
            { reply = "agent.generate_commit_message", index = 2, value = { message = "Current" } },
            { reply = "agent.generate_commit_message", value = { message = "Stale" } },
            { key = "Enter" },
        },
    }
    assert(state.result == "Current")
end)

red.test("the author can discard a draft", function(t)
    local state = t:run {
        command = "SuggestMessage",
        args = { diff = "+line" },
        defer = { "agent.generate_commit_message" },
        steps = {
            { reply = "agent.generate_commit_message", value = { message = "Candidate" } },
            { key = "Escape" },
        },
    }
    assert(state.finished and not state.dialog)
end)
