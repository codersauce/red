---@meta red

---@class RedError
---@field code string
---@field message string
---@field result? table

---@class RedBuffer
---@field id integer Stable live buffer identity.
---@field name string
---@field path? string
---@field display_path? string
---@field dirty boolean
---@field alternate boolean
---@field active boolean
---@field line integer
---@field column integer

---@class RedPreview
---@field key string Stable ID for reusing a preview.
---@field name? string A label for the preview buffer.
---@field text string
---@field line? integer Zero-based line to reveal.
---@field syntax? string A filename for choosing the highlighter.
---@field side? string

---@class RedPreviewResult
---@field buffer_index integer
---@field reused boolean
---@field side? string

---@class RedEditorInfo
---@field buffers RedBuffer[]
---@field theme table
---@field [string] any

---@class RedPosition
---@field line integer Zero-based line.
---@field character integer Zero-based Unicode scalar in document edits; UTF-16 for LSP.

---@class RedRange
---@field start RedPosition
---@field end RedPosition Exclusive.

---@class RedEdit
---@field range RedRange
---@field text string
---@field expected_text? string

---@class RedApply
---@field path? string
---@field label? string
---@field expected_revision integer
---@field edits RedEdit[]

---@class RedUndo
---@field path? string
---@field transaction_id string

---@class RedDocument
---@field path? string
---@field text string
---@field revision integer
---@field buffer_index integer

---@class RedSnapshotResult
---@field document RedDocument
---@field ok boolean

---@class RedTransaction
---@field transaction_id string
---@field revision integer
---@field ok boolean

---@class RedPickOptions
---@field title? string
---@field label? string Display field on a record. Defaults to label.

---@class RedPickerItem
---@field id string
---@field label string
---@field kind? string
---@field annotation? string
---@field detail? string
---@field data? any
---@field preview? table

---@class RedPickerHandlers
---@field selected? fun(item: RedPickerItem)
---@field cancelled? fun()
---@field changed? fun(item: RedPickerItem)
---@field action? fun(event: table)
---@field query? fun(query: string)

---@class RedComposerHandlers
---@field submitted? fun(text: string)
---@field cancelled? fun()

---@class RedProcessOptions
---@field command string
---@field args? string[]
---@field cwd? string
---@field stdin? string

---@class RedCommand
---@field name string
---@field title? string
---@field category? string
---@field description? string
---@field aliases? string[]
---@field visible? boolean
---@field scope? "global"|"editor"
---@field args? table<string,string>
---@field result? string
---@field agent? boolean
---@field arguments? boolean
---@field completions? string[][]
---@field run fun(ctx: Red, args: table): any?, RedError?

---@class RedFixture
---@field buffers? {name:string,text:string?}[]
---@field command? string
---@field args? table
---@field steps? table[]
---@field defer? string[]
---@field processes? string[]

---@class RedFixtureResult
---@field active? string
---@field buffer_id integer
---@field text string
---@field revision integer
---@field screen string[]
---@field calls string[]
---@field result any
---@field dialog boolean
---@field finished boolean
---@field timers integer

---@class RedTest
---@field run fun(self:RedTest, fixture:RedFixture): RedFixtureResult

---@alias RedHandler fun(ctx: Red, event: table)

---@class RedLivePicker: RedPickerHandlers
---@field title string
---@field items RedPickerItem[]
---@field options? table

---@class RedPickerHandle
---@field close fun(self: RedPickerHandle)
---@field items fun(self: RedPickerHandle, items: RedPickerItem[])
---@field status fun(self: RedPickerHandle, text: string)
---@field busy fun(self: RedPickerHandle, busy: boolean)
---@field select fun(self: RedPickerHandle, key: string)

---@class RedPanelHandle
---@field close fun(self: RedPanelHandle)
---@field focus fun(self: RedPanelHandle)
---@field update fun(self: RedPanelHandle, blocks: table[])
---@field append fun(self: RedPanelHandle, block: string, text: string)

---@class RedProcessHandle
---@field id string
---@field stop fun(self: RedProcessHandle)

---@class RedWatchHandle
---@field id integer
---@field close fun(self: RedWatchHandle)

---@alias RedProcessHandler fun(ctx:Red, event:RedEventProcessId)

---@class RedAgentActivityUpdate
---@field activity "thought"|"tool"
---@field phase "updated"|"started"|"finished"
---@field session_update "agent_thought_chunk"|"tool_call"|"tool_call_update" Legacy discriminator.
---@field tool_call_id? string
---@field kind? string
---@field title? string
---@field full_title? string
---@field status? "in_progress"|"completed"|"failed"|"cancelled"
---@field detail? string
---@field picture? string Markdown for an image file that the tool opened or made.
