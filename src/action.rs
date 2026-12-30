//! Semantic operations exchanged by configuration, surfaces, plugins and the editor.
//!
//! Mapping resolution produces an action. The editor owns execution and side effects.

use crossterm::event::KeyModifiers;
use serde::{Deserialize, Serialize};
use serde_json::Value;
mod keys;
pub use keys::{KeyAction, Keys};

use std::collections::BTreeMap;

use crate::{
    buffer::BufferId,
    editing::{Content, Mode},
    lsp::{
        Command as LspCommand, CompletionResponseItem, DocumentEdit as LspDocumentEdit,
        LspRequestSource, ProgressParams, ServerRequest as LspServerRequest,
        WorkspaceEditOperation as LspWorkspaceEditOperation,
    },
    notification::MessageAction,
    plugin_contract::{
        catalog::CatalogPackage,
        dialogs::{
            ComposerCallback, ComposerHandle, LegacyPickerOptions, PickerCallback, PickerHandle,
        },
        location::{OpenLocationTarget, PluginLocation},
        TextPanelDraftRevision, TextPanelTurnPart,
    },
    theme::layout::StatuslineConfig,
    undo::TextRange,
};

/// Transient tool-picker choices. They cannot authorize changes via a mapping.
#[derive(Debug, Clone, PartialEq)]
pub enum ToolChoice {
    Select(usize),
    Advanced,
    DismissSetup,
    ChooseCandidate,
    UseCandidate(usize),
    ReviewMissing,
    ProjectScope(bool),
    Profiles,
    Profile(usize),
    Optional(usize),
    ProfileMenu,
    ReviewProfile { update: bool, latest: bool },
    Details,
    Check,
    Locate,
    Path(String),
    Install(bool),
    Forget,
    Rollback,
    Apply,
    Back,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
/// Semantic editor operation produced by keymaps, commands, UI, or plugins.
///
/// Actions describe intent but do not mutate state themselves. The editor
/// serializes their execution through its event loop and canonical edit
/// transaction boundary.
pub enum Action {
    /// A resolved modal command from file input. The host executes it against the active revision.
    #[serde(skip)]
    VimletInput(vimlet::Input),
    #[cfg(feature = "helix")]
    #[serde(skip)]
    FelixInput {
        key: String,
        owner: (BufferId, crate::window_types::WindowId, u64, u64),
    },
    #[cfg(feature = "helix")]
    #[serde(skip)]
    FelixPaste {
        text: String,
        owner: (BufferId, crate::window_types::WindowId, u64, u64),
    },
    #[cfg(feature = "helix")]
    #[serde(skip)]
    FelixPreviewCompletion,
    #[cfg(feature = "helix")]
    #[serde(skip)]
    FelixCompletionKey {
        item: Box<CompletionResponseItem>,
        key: crossterm::event::KeyEvent,
        owner: (BufferId, crate::window_types::WindowId, u64, u64),
        resolve: bool,
    },
    #[cfg(feature = "helix")]
    FelixDocumentDiagnostics,
    #[cfg(feature = "helix")]
    FelixChangedFiles,
    #[cfg(feature = "helix")]
    FelixFormatRange,
    #[cfg(feature = "helix")]
    FelixSymbolHighlights,
    #[cfg(feature = "helix")]
    FelixToggleComments,
    #[cfg(feature = "helix")]
    FelixLineComments,
    #[cfg(feature = "helix")]
    FelixBlockComments,
    #[cfg(feature = "helix")]
    FelixSwapWindow(crate::window_types::Direction),
    #[cfg(feature = "helix")]
    FelixTransposeWindow,
    #[cfg(feature = "helix")]
    FelixSplitAtFile(bool),
    #[cfg(feature = "helix")]
    FelixCopyBetweenRegisters,
    /// A Helix typed command and its raw arguments, such as `sort -r`.
    #[cfg(feature = "helix")]
    FelixTypedCommand(String, String),
    #[cfg(feature = "helix")]
    FelixClipboardYank,
    #[cfg(feature = "helix")]
    FelixClipboardYankPrimary,
    #[cfg(feature = "helix")]
    FelixClipboardReplace,
    #[cfg(feature = "helix")]
    FelixClipboardBefore,
    #[cfg(feature = "helix")]
    FelixClipboardAfter,
    /// Starts an editor-owned pointer gesture in terminal-cell coordinates.
    MousePress {
        column: u16,
        row: u16,
        modifiers: KeyModifiers,
    },
    /// Extends or releases the editor's captured pointer gesture.
    MouseDrag {
        column: u16,
        row: u16,
        finish: bool,
    },
    Quit(bool),
    /// Quits even from a terminal or a preview, which `Quit` only closes.
    QuitAll(bool),
    Save,
    /// Overwrites the backing file after an explicit `:w!` or conflict confirmation.
    ForceSave,
    /// Overwrites the backing file only if it's still the version that the conflict dialog
    /// showed.
    #[serde(skip)]
    OverwriteReviewedFile,
    SaveAll,
    /// Writes every modified buffer, overwriting changed files, after `:wqa!` or `:xa!`.
    ForceSaveAll,
    SaveAs(String),
    /// Overwrites an explicitly selected destination after `:w! {file}`.
    ForceSaveAs(String),
    /// Shows the backing file beside the current buffer as a unified conflict diff.
    CompareFileOnDisk,
    EnterMode(Mode),
    RestoreLastVisualSelection,
    /// Opens a bounded inline edit for the enclosing function or exact selection.
    InlineAssist,
    /// Adds a temporary sample annotation for the current line or visual range.
    AddSampleInlineComment,
    /// Clears the current buffer's session-local inline annotations.
    ClearInlineComments,
    /// Shows the full annotation at the cursor.
    ShowInlineComment,
    /// Dismisses the selected annotation without changing source text.
    DismissInlineComment,
    NextInlineComment,
    PreviousInlineComment,
    NextOverlappingInlineComment,
    PreviousOverlappingInlineComment,
    /// Opens a live Agent-owned source annotation selected from transcript prose.
    #[serde(skip)]
    OpenAgentAnnotation(uuid::Uuid),
    #[serde(skip)]
    OpenInlineComment(uuid::Uuid),
    #[serde(skip)]
    FocusInlineComment(uuid::Uuid),
    #[serde(skip)]
    ChooseInlineComment(uuid::Uuid),
    #[serde(skip)]
    NavigateInlineCommentCard {
        id: uuid::Uuid,
        backwards: bool,
    },
    #[serde(skip)]
    RefineInlineComment(uuid::Uuid),
    #[serde(skip)]
    ResolveInlineComment(uuid::Uuid),
    #[serde(skip)]
    DismissInlineCommentById(uuid::Uuid),
    /// Starts a new discussion about the exact opened annotation.
    #[serde(skip)]
    AskInlineComment {
        id: uuid::Uuid,
        in_agent: bool,
    },
    #[serde(skip)]
    NavigateOverlappingInlineComment {
        id: uuid::Uuid,
        backwards: bool,
        open: bool,
    },
    /// Submits the current inline instruction.
    SubmitInlineAssist(String),
    /// Closes an empty prompt, confirms an unsent draft, or hides a running request.
    HideInlineAssist,
    SaveInlineAssistDraft,
    DiscardInlineAssistDraft,
    /// Compatibility alias for the unified InlineHistory surface.
    OpenInlineActivity,
    RestoreInlineAssistAnnotations,
    OpenInlineJob(String),
    /// Reopens the most recent background completion, even after its notice expires.
    OpenLatestInlineCompletion,
    OpenInlineCompletion(String),
    ApplyPendingInlineAssist,
    /// Approval emitted only by a request-bound code-edit review.
    #[serde(skip)]
    ApplyReviewedInlineAssist(String),
    #[serde(skip)]
    ViewInlineChanges {
        request_id: String,
        hunk: usize,
    },
    #[serde(skip)]
    UndoInlineChange(String),
    RejectPendingInlineAssist,
    /// Cancels and destroys the ephemeral inline session.
    CancelInlineAssist,
    /// Leaves refinement and returns to the applied-result controls.
    CancelInlineAssistRefine,
    /// Keeps the unsaved inline edit and closes its ephemeral session.
    KeepInlineAssist,
    /// Undoes the latest inline-assist transaction.
    UndoInlineAssist,
    /// Opens a follow-up prompt scoped to the current inline result.
    RefineInlineAssist,
    /// Reads the full retained answer without closing its inline session.
    ViewInlineAssistAnswer,
    /// Hands the edited range and discussion to the full Agent workflow.
    EscalateInlineAssist,
    StageInlineAssistHandoff {
        request_id: Option<String>,
        #[serde(default)]
        comment_followup: Option<Box<crate::inline_history::InlineCommentContext>>,
        prompt: String,
        expected_draft: Option<TextPanelDraftRevision>,
    },
    ViewInlineAgentChanges {
        request_id: String,
        outcome: usize,
        change: usize,
    },
    EnterSearch(SearchDirection),

    Undo,
    Redo,
    SelectPreviousUndoBranch,
    SelectNextUndoBranch,
    RevertTransaction(String),
    /// The user's answer about an agent edit to a buffer with unsaved changes.
    AgentUnsavedEditChoice(AgentUnsavedChoice),
    /// Bound to a pending thread start, never available to config or plugins.
    #[serde(skip)]
    ConfirmCodexWorkspace {
        id: uuid::Uuid,
        allow: bool,
    },
    /// Bound to a pending oh-my-pi start, never available to config or plugins.
    #[serde(skip)]
    ConfirmOmpWorkspace {
        id: uuid::Uuid,
        allow: bool,
    },
    /// Only the live confirmation dialog can grant a single native request.
    #[serde(skip)]
    AgentNativeApproval {
        id: uuid::Uuid,
        accept: bool,
    },
    /// Only the live confirmation dialog can share a terminal of the user's.
    #[serde(skip)]
    AgentTerminalAccess {
        id: uuid::Uuid,
        access: Option<crate::agent_tools::terminal::TerminalAccess>,
    },
    /// Only the guide's own confirmation dialog can answer for the user.
    #[serde(skip)]
    GuideAnswer {
        question: u64,
        accepted: bool,
    },
    RepeatLastChange,
    PlayMacro(char),
    SetMark(char),
    JumpToMark {
        mark: char,
        linewise: bool,
    },
    Substitute(SubstituteCommand),
    ConfirmSubstitute(SubstituteDecision),
    SetMacroRegister {
        register: char,
        keys: String,
    },
    PrintRegisters,
    InsertString(String),
    InsertPastedText(String),

    FindNext,
    FindPrevious,
    FindCharForward {
        target: char,
        count: u16,
    },
    TillCharForward {
        target: char,
        count: u16,
    },
    FindCharBackward {
        target: char,
        count: u16,
    },
    TillCharBackward {
        target: char,
        count: u16,
    },
    RepeatCharSearch(u16),
    RepeatCharSearchOpposite(u16),
    RepeatSearch,
    RepeatSearchOpposite,
    CommitSearch,
    CancelSearch,
    ClearSearchHighlight,
    SearchWordUnderCursor,
    SelectNextOccurrence,
    AddCursorUp,
    AddCursorDown,
    #[serde(skip)]
    ToggleMultiCursorExtendMode,
    #[serde(skip)]
    ExtendMultiSelectionLeft,
    #[serde(skip)]
    ExtendMultiSelectionRight,
    #[serde(skip)]
    ExtendMultiSelectionWordForward,
    #[serde(skip)]
    ExtendMultiSelectionWordEnd,
    #[serde(skip)]
    ExtendMultiSelectionLineStart,
    #[serde(skip)]
    ExtendMultiSelectionLineEnd,
    #[serde(skip)]
    InvertMultiSelection,
    #[serde(skip)]
    SelectPreviousOccurrence,
    #[serde(skip)]
    SkipMultiSelection,
    #[serde(skip)]
    RemoveActiveMultiSelection,
    #[serde(skip)]
    ChangeMultiSelection,
    #[serde(skip)]
    InsertAtMultiSelectionStart,
    #[serde(skip)]
    AppendAtMultiSelectionEnd,
    #[serde(skip)]
    DeleteMultiSelection,
    #[serde(skip)]
    DeleteMultiSelectionBlackHole,
    #[serde(skip)]
    PasteAfterMultiSelection,
    #[serde(skip)]
    PasteBeforeMultiSelection,
    #[serde(skip)]
    YankMultiSelection,
    #[serde(skip)]
    ClearMultiSelection,

    MoveUp,
    MoveDown,
    MoveLeft,
    MoveRight,
    MoveToLineEnd,
    MoveToLineStart,
    MoveToFirstLineChar,
    MoveToLastLineChar,
    MoveToViewportTop(u16),
    MoveToViewportMiddle,
    MoveToViewportBottom(u16),
    MoveScreenLineUp,
    MoveScreenLineDown,
    MoveToScreenLineEnd,
    MoveToScreenLineStart,
    MoveToScreenLineFirstNonBlank,
    MoveLineToViewportCenter,
    MoveLineToViewportBottom,
    MoveToBottom,
    MoveToTop,
    MoveTo(usize, usize),
    MoveToFilePos(String, usize, usize),
    OpenLocation(PluginLocation, OpenLocationTarget),
    OpenExternalUrl(String),
    /// Follows the Markdown link at the source cursor without requiring an LSP.
    FollowLink,
    /// Opens a Markdown link in a dedicated, reusable destination split.
    FollowLinkInSplit,
    /// Releases the current Markdown pane's destination without closing it.
    ClearLinkDestination,
    /// Toggles the Markdown task marker on the current source line.
    ToggleMarkdownTask,
    MoveToNextWord,
    MoveToPreviousWord,
    MoveToNextBigWord,
    MoveToNextWordEnd,
    MoveToPreviousWordEnd,
    MoveToNextBigWordEnd,
    MoveToPreviousBigWord,
    MoveToPreviousBigWordEnd,
    MoveToNextParagraph,
    MoveToPreviousParagraph,
    MoveToNextSentence,
    MoveToPreviousSentence,
    MoveToNextCall,
    MoveToPreviousCall,
    MoveToNextFunction,
    MoveToPreviousFunction,
    MoveToNextClass,
    MoveToPreviousClass,
    MoveToFilePercent(usize),
    MatchitForward,
    MatchitBackward,
    MatchitPreviousUnmatched,
    MatchitNextUnmatched,
    MatchitSelectAround,

    PageDown,
    PageUp,
    HalfPageDown(u16),
    HalfPageUp(u16),
    /// Scrolls the view up by `[count]` lines (default 1) and leaves the cursor
    /// in place until it would leave the screen.
    ScrollLineUp(u16),
    /// Scrolls the view down by `[count]` lines (default 1). `Ctrl-E` stays the
    /// file tree; the default binding is `Alt-e`.
    ScrollLineDown(u16),
    ScrollUp,
    ScrollDown,
    ScrollViewLeft,
    ScrollViewRight,
    ScrollViewHalfPageLeft,
    ScrollViewHalfPageRight,
    ScrollCursorToViewStart,
    ScrollCursorToViewEnd,
    ToggleWrap,
    SetWrap(bool),
    ToggleMarkdownTables,
    /// Shows or hides inline Markdown syntax when measuring wrapped lines.
    ToggleMarkdownConceal,
    /// Shows or hides `==highlight==` markers in Markdown.
    ToggleMarkdownExtendedMarks,
    /// Opens the heading outline for the current Markdown buffer.
    MarkdownOutline,
    /// Shows or hides rendered Mermaid diagrams in the current window.
    ToggleMarkdownMermaid,
    /// Shows or hides the rendered YAML frontmatter table in the current window.
    ToggleMarkdownFrontmatter,
    /// Shows or hides rendered LaTeX math in the current window.
    ToggleMarkdownMath,
    /// Spills blood over the page and wears the Blood theme until it is used again.
    ToggleBloodMode,
    SetRelativeLineNumbers(bool),

    DeletePreviousChar,
    /// In Insert mode, deletes the word before the cursor (`Ctrl-w`).
    DeletePreviousWord,
    /// In Insert mode, deletes the text before the cursor on this line (`Ctrl-u`).
    DeleteToLineStart,
    /// In Insert mode, waits for the name of the register to insert (`Ctrl-r`).
    InsertRegister,
    /// In Insert mode, inserts a register at the cursor.
    InsertFromRegister(char),
    DeleteCharAtCursorPos,
    DeleteCurrentLine,
    DeleteCurrentLines(u16),
    DeleteLineAt(usize),
    DeleteCharAt(usize, usize),
    DeleteRange(usize, usize, usize, usize),
    DeleteTextRange(TextRange),
    ChangeTextRange(TextRange),
    YankTextRange(TextRange),
    DeleteLinewiseRange(TextRange),
    ChangeLinewiseRange(TextRange),
    YankLinewiseRange(TextRange),
    ChangeCurrentLine,
    ChangeCurrentLines(u16),
    DeleteWord,
    DeleteToLineEnd(u16),
    ChangeToLineEnd(u16),
    YankToLineEnd(u16),
    DeletePreviousChars(u16),
    ChangeCharsAtCursor(u16),
    JoinLines(u16),
    JoinLinesKeepSpaces(u16),
    JoinLinesInRange {
        start_line: usize,
        end_line: usize,
        keep_spaces: bool,
    },
    ToggleCharCase(u16),
    AdjustNumber {
        delta: i32,
        progressive: bool,
    },
    SwapNextParameter,
    SwapPreviousParameter,
    SwapNextFunction,
    SwapPreviousFunction,
    StartCommentOperator(u16),
    ToggleCommentLines(u16),
    ToggleCommentRange(TextRange),
    ToggleCommentSelection,
    StartFormatOperator(u16),
    FormatTextRange(TextRange),
    FormatSelection,
    StartLowercaseOperator(u16),
    StartUppercaseOperator(u16),
    StartToggleCaseOperator(u16),
    TransformTextRange {
        range: TextRange,
        transform: CaseTransform,
    },
    TransformSelection(CaseTransform),
    ReplaceSelection(char),

    InsertNewLine,
    InsertCharAtCursorPos(char),
    InsertLineAt(usize, Option<String>),
    InsertLineBelowCursor,
    InsertLineAtCursor,
    InsertTab,

    ReplaceCharsAtCursor {
        character: char,
        count: u16,
    },

    ReplaceLineAt(usize, String),

    IndentLine,
    IndentSelection(u16),
    UnindentLine,
    UnindentSelection(u16),

    GoToLine(usize),
    GoToDefinition,
    /// Code-reading command. The string is a small verb such as `toggle` or `follow`.
    ExploreCommand(String),

    JumpBack,
    JumpForward,

    DumpHistory,
    DumpBuffer,
    DumpDiagnostics,
    DumpCapabilities,
    DumpTimers,
    DoPing,
    Command(String),
    /// Executes one non-interactive built-in Ex command over a stable buffer-ID snapshot.
    BufferDo {
        command: String,
        start: Option<u64>,
        end: Option<u64>,
    },
    PluginCommand(String),
    SetCursor(usize, usize),
    SetWaitingKey(Box<KeyAction>),
    /// Opens an empty, unnamed buffer in the active editor window.
    NewBuffer,
    /// Switches to the existing buffer selected by its stable process-local identity.
    OpenBufferById(u64),
    OpenBuffer(String),
    /// Assigns a file path to the current buffer without writing it to disk.
    SetBufferName(String),
    OpenFile(String),
    ReloadFile(bool),

    NextBuffer,
    PreviousBuffer,
    /// Displays open buffers, stable numbers, active state, and unsaved markers.
    ListBuffers,
    /// Switches to the most recently used other buffer.
    AlternateBuffer,
    DeleteBuffer(bool),
    FilePicker,
    CommandPalette,
    /// Opens contextual, searchable keyboard help without replacing the active surface.
    KeyboardShortcuts,
    /// Open or close the layer for talking to the editor.
    Guide,
    /// Opens keyboard help on every Red shortcut that matches the text.
    SearchKeyboardShortcuts(String),
    OpenSyntaxPicker,
    ThemeBrowser(ThemeBrowserAction),
    SetSyntax(String),
    OpenWhatsNew,
    UpdateRed,
    OpenLearn,
    StartLearnLesson,
    StartLearnLessonAt(String),
    ExitLearnLesson,
    RestartLearnLesson,
    FinishLearnLesson,
    OpenWelcome,
    DismissWelcome,
    StartTutorial(TutorialTrack),
    ResumeTutorial,
    AdvanceTutorial,
    ExitTutorial,
    DismissTutorialDemo,
    AcceptTutorialProposal,
    RejectTutorialProposal,
    CreateStarterConfig,
    OpenStatuslineManager,
    OpenDiagnosticsPicker,
    OpenErrorDiagnosticsPicker,
    PreviewStatuslineLayout(StatuslineConfig),
    SaveStatuslineLayout(StatuslineConfig),
    CancelStatuslineLayout(StatuslineConfig),
    ConfigDiagnostics,
    PluginStatus,
    ReloadLanguages,
    /// Restarts one server by name, or every server of the current file.
    RestartLanguageServer(Option<String>),
    ShowDialog,
    CloseDialog,
    OpenInlineHistory,
    InlineHistoryAction(crate::inline_history::HistoryAction),
    ClearDiagnostics(String, Vec<usize>),
    RefreshDiagnostics,
    Refresh,
    ShowLineDiagnostics,
    NextDiagnostic,
    PreviousDiagnostic,
    Hover,
    ExecuteLspCommand(Box<LspCommand>),
    FormatDocument,
    CodeAction,
    SignatureHelp,
    StartRename,
    RenameSymbol(String),
    ApplyLspWorkspaceEdit {
        documents: Vec<LspDocumentEdit>,
        expected_revisions: Vec<(String, u64)>,
        command: Option<Box<LspCommand>>,
        label: String,
        source: Option<LspRequestSource>,
    },
    ApplyLspWorkspaceEditOperations {
        operations: Vec<LspWorkspaceEditOperation>,
        expected_revisions: Vec<(String, u64)>,
        command: Option<Box<LspCommand>>,
        label: String,
        response: Option<Box<LspServerRequest>>,
        save_after_uri: Option<String>,
        save_as: Option<String>,
        save_previous_file: Option<String>,
        source: Option<LspRequestSource>,
    },
    CompleteLspFormatSave {
        buffer_id: BufferId,
        uri: String,
        save_as: Option<String>,
        previous_file: Option<String>,
        warning: Option<String>,
    },
    RetryLspFormatSave {
        buffer_id: BufferId,
        uri: String,
        save_as: Option<String>,
        previous_file: Option<String>,
    },
    RestoreLspFormatSave {
        buffer_id: BufferId,
        uri: String,
        previous_file: Option<String>,
        warning: String,
    },
    RespondLspWorkspaceEdit {
        request: Box<LspServerRequest>,
        applied: bool,
        failure_reason: Option<String>,
    },
    Print(String),
    PrintWarning(String),
    OpenMessages,
    OpenTasks,
    PublishIssue {
        owner: String,
        key: String,
        message: String,
        remedy: String,
    },
    ResolveIssue {
        owner: String,
        key: String,
    },
    MessageHistory(MessageAction),
    /// Executes an explicit user-entered Ex shell command outside plugin APIs.
    #[serde(skip)]
    RunShell(String),
    /// Filters an explicitly selected Ex line range through the user's shell.
    #[serde(skip)]
    RunShellFilter {
        command: String,
        start_line: usize,
        end_line: usize,
    },
    /// Interrupts the shell command currently selected in message history.
    #[serde(skip)]
    CancelShellCommand,

    OpenTextPanelTurnActions,
    /// Shows the start of the answer in the focused text panel, then of the one before.
    TextPanelAnswerStart,
    /// Returns the focused text panel to the live end of its transcript.
    TextPanelLatestOutput,
    CopyTextPanelTurn {
        panel_id: String,
        prompt_id: String,
        part: TextPanelTurnPart,
    },
    ReuseTextPanelPrompt {
        panel_id: String,
        prompt_id: String,
        expected_draft: Option<TextPanelDraftRevision>,
    },
    OpenPicker(Option<String>, Vec<String>, Option<i32>),
    OpenLivePicker(
        Option<String>,
        Vec<String>,
        Option<i32>,
        LegacyPickerOptions,
    ),
    Picked(String, Option<i32>),
    RecordPickerHistory {
        key: String,
        query: String,
    },
    PreviewTheme(String),
    SetTheme(String),
    Suspend,

    Yank,
    YankCurrentLine,
    /// Copies the fenced block under the cursor without the fences.
    #[serde(rename = "yank-code-block", alias = "YankCodeBlock")]
    YankCodeBlock,
    YankCurrentLines(u16),
    Delete,
    ChangeSelection,
    Paste,
    PasteBefore,
    InsertBlock,
    AppendBlock,

    InsertText {
        x: usize,
        y: usize,
        content: Content,
    },
    BufferText(Value),

    RequestCompletion,
    Copilot(String),
    CopilotEnableAndSignIn,
    RequestInlineCompletion,
    AcceptInlineCompletion,
    DismissInlineCompletion,
    CopilotFinishSignIn(Value),
    CopilotCopySignInCode(String),
    CopilotRetrySignIn,
    CopilotDismissSignIn,
    CopilotRespond {
        id: Value,
        result: Value,
    },
    RequestCompletionWithTrigger(char),
    ApplyCompletion {
        item: Box<CompletionResponseItem>,
        commit_character: Option<char>,
    },
    /// Applies a selected item after its deferred language-server fields arrive.
    #[serde(skip)]
    ApplyResolvedCompletion {
        item: Box<CompletionResponseItem>,
        commit_character: Option<char>,
    },
    /// Advances to the next editable language-server snippet placeholder.
    #[serde(skip)]
    NextSnippetPlaceholder,
    /// Returns to the preceding editable language-server snippet placeholder.
    #[serde(skip)]
    PreviousSnippetPlaceholder,
    /// Removes the currently selected snippet placeholder without leaving insert mode.
    #[serde(skip)]
    DeleteSnippetPlaceholder,
    ShowProgress(ProgressParams),
    NotifyPlugins(String, Value),
    NotifyPlugin(String, String, Value),
    NotifyPicker(PickerHandle, Box<PickerCallback>),
    NotifyComposer(ComposerHandle, Box<ComposerCallback>),
    ResolvePluginRequest(i64, Value),
    ViewLogs,
    ListPlugins,
    PluginManagerSelect(String),
    PluginManagerCatalogLoaded {
        catalog_url: String,
        packages: Vec<CatalogPackage>,
        error: Option<String>,
    },
    PluginManagerCatalogConsent {
        catalog_url: String,
        package: Box<CatalogPackage>,
    },
    PluginManagerTrustConsent(String),
    #[serde(skip)]
    PluginManagerTrustConfirmed {
        package: String,
        digests: BTreeMap<String, String>,
    },
    #[serde(skip)]
    PluginManagerCatalogInstall {
        catalog_url: String,
        package: Box<CatalogPackage>,
        trust_native_grammars: bool,
    },
    PluginManagerInstall(String),
    /// Decisions are only accepted from the editor dialog that offered them.
    #[serde(skip)]
    PackageDecision(u64, Option<bool>),
    #[serde(skip)]
    LanguageTool(u64, ToolChoice),
    PluginManagerAction(String),
    PluginManagerFinished {
        #[serde(default)]
        package: Option<String>,
        message: String,
        reload_languages: bool,
        restart_plugins: bool,
    },

    // Window management actions
    SplitHorizontal,
    SplitVertical,
    /// Creates a horizontal split containing a fresh unnamed buffer.
    SplitHorizontalNewBuffer,
    /// Creates a vertical split containing a fresh unnamed buffer.
    SplitVerticalNewBuffer,
    SplitHorizontalWithFile(String),
    SplitVerticalWithFile(String),
    CloseWindow,
    NextWindow,
    PreviousWindow,
    MoveWindowUp,
    MoveWindowDown,
    MoveWindowLeft,
    MoveWindowRight,
    MoveWindowToLeft,
    MoveWindowToBottom,
    MoveWindowToTop,
    MoveWindowToRight,
    EnterPaneResizeMode,
    ExitPaneResizeMode,
    MovePaneDividerUp(usize),
    MovePaneDividerDown(usize),
    MovePaneDividerLeft(usize),
    MovePaneDividerRight(usize),
    ResizeWindowUp(usize),
    ResizeWindowDown(usize),
    ResizeWindowLeft(usize),
    ResizeWindowRight(usize),
    BalanceWindows,
    ResetPanelLayout(Option<String>),
    MaximizeWindow,
    TogglePaneZoom,
    OnlyWindow,
    /// Open a shell in a new window below this one.
    OpenTerminal,
    /// Run a command line in a new terminal window.
    RunInTerminal(String),
    /// Jump to the last terminal, opening one if needed, or back from it.
    ToggleTerminal,
    /// Stop following a terminal's output to move through, search and copy it.
    FreezeTerminal,
    /// Return frozen terminal output to its running program.
    ResumeTerminal,
    /// Send the terminal prefix key itself to the program.
    SendTerminalPrefix,
    /// Take control of a terminal the agent opened, or return it.
    ToggleTerminalControl,
    /// Show the next terminal of the same conversation, or of the user's own.
    NextTerminal,
    /// Move to the end of the next or previous command in frozen output.
    TerminalChapter(bool),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
/// Direction in which an editor search traverses the buffer.
pub enum SearchDirection {
    /// Search toward the end of the buffer.
    Forward,
    /// Search toward the beginning of the buffer.
    Backward,
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
/// Case transformation applied by an editor action.
pub enum CaseTransform {
    /// Convert cased characters to lowercase.
    Lower,
    /// Convert cased characters to uppercase.
    Upper,
    /// Invert the case of each cased character.
    Toggle,
}

/// Actions from the built-in theme browser and its appearance settings.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub enum ThemeBrowserAction {
    Open(Option<PickerHandle>),
    BackToList,
    Settings,
    Choose(crate::theme::ThemeMode),
    ToggleAutomatic,
    Preview(Option<String>),
    Save {
        name: String,
        slot: Option<crate::theme::ThemeMode>,
        return_to_settings: bool,
    },
    Cancel {
        return_to_settings: bool,
    },
}

#[allow(unused)]
/// Viewport placement requested after jumping to a line.
pub enum GoToLinePosition {
    /// Place the target at the top of the viewport.
    Top,
    /// Place the target near the viewport center.
    Center,
    /// Place the target at the bottom of the viewport.
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
/// User response while confirming individual substitute matches.
pub enum SubstituteDecision {
    /// Replace this match.
    Yes,
    /// Skip this match.
    No,
    /// Replace this and every remaining match without prompting.
    All,
    /// Stop without replacing this or later matches.
    Quit,
    /// Replace this match and then stop.
    Last,
}

impl SearchDirection {
    pub(crate) fn opposite(self) -> Self {
        match self {
            Self::Forward => Self::Backward,
            Self::Backward => Self::Forward,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// Parsed and line-resolved substitute command awaiting execution.
pub struct SubstituteCommand {
    pub(crate) start_line: usize,
    pub(crate) end_line: usize,
    pub(crate) pattern: String,
    pub(crate) replacement: String,
    pub(crate) replace_all: bool,
    pub(crate) case_insensitive: bool,
    pub(crate) confirm: bool,
    #[serde(default)]
    pub(crate) suppress_errors: bool,
}

/// What the user decided about an agent edit to a buffer with unsaved changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentUnsavedChoice {
    /// Apply the edit and leave the buffer unsaved.
    KeepUnsaved,
    /// Apply the edit and save the buffer, including the user's changes.
    SaveAll,
    /// Leave the buffer alone; the agent is told the user declined.
    Decline,
}

/// Length and audience of a guided editor tour.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TutorialTrack {
    /// The complete tour, including modal editing, Git, and theme customization.
    #[default]
    Guided,
    /// A short tour for people already comfortable with Vim.
    Quick,
}

impl Action {
    pub(crate) fn is_navigation(&self) -> bool {
        self.is_pure_motion()
            || matches!(
                self,
                Action::ScrollUp
                    | Action::ScrollDown
                    | Action::ScrollLineUp(_)
                    | Action::ScrollLineDown(_)
            )
    }

    pub(crate) fn is_pure_motion(&self) -> bool {
        matches!(
            self,
            Action::MoveUp
                | Action::MoveDown
                | Action::MoveLeft
                | Action::MoveRight
                | Action::MoveToViewportTop(_)
                | Action::MoveToViewportMiddle
                | Action::MoveToViewportBottom(_)
                | Action::MoveScreenLineUp
                | Action::MoveScreenLineDown
                | Action::MoveToScreenLineEnd
                | Action::MoveToScreenLineStart
                | Action::MoveToScreenLineFirstNonBlank
                | Action::MoveToNextWord
                | Action::MoveToPreviousWord
                | Action::MoveToNextBigWord
                | Action::MoveToNextWordEnd
                | Action::MoveToPreviousWordEnd
                | Action::MoveToNextBigWordEnd
                | Action::MoveToPreviousBigWord
                | Action::MoveToPreviousBigWordEnd
                | Action::MoveToNextParagraph
                | Action::MoveToPreviousParagraph
                | Action::MoveToNextSentence
                | Action::MoveToPreviousSentence
                | Action::MoveToNextCall
                | Action::MoveToPreviousCall
                | Action::MoveToNextFunction
                | Action::MoveToPreviousFunction
                | Action::MoveToNextClass
                | Action::MoveToPreviousClass
                | Action::FindCharForward { .. }
                | Action::TillCharForward { .. }
                | Action::FindCharBackward { .. }
                | Action::TillCharBackward { .. }
                | Action::RepeatCharSearch(_)
                | Action::RepeatCharSearchOpposite(_)
                | Action::MatchitForward
                | Action::MatchitBackward
                | Action::MatchitPreviousUnmatched
                | Action::MatchitNextUnmatched
        )
    }

    pub(crate) fn is_selection_motion(&self) -> bool {
        self.is_pure_motion()
            || matches!(
                self,
                Action::FindNext
                    | Action::FindPrevious
                    | Action::RepeatSearch
                    | Action::RepeatSearchOpposite
                    | Action::SearchWordUnderCursor
                    | Action::MoveToLineEnd
                    | Action::MoveToLineStart
                    | Action::MoveToFirstLineChar
                    | Action::MoveToLastLineChar
                    | Action::MoveToBottom
                    | Action::MoveToTop
                    | Action::MoveTo(_, _)
                    | Action::MoveToFilePercent(_)
                    | Action::PageDown
                    | Action::PageUp
                    | Action::HalfPageDown(_)
                    | Action::HalfPageUp(_)
                    | Action::GoToLine(_)
            )
    }

    pub(crate) fn is_visual_inherited(&self, mode: Mode) -> bool {
        self.is_selection_motion()
            || matches!(self, Action::EnterMode(Mode::Command))
            || matches!((mode, self), (Mode::Visual, Action::SelectNextOccurrence))
    }
}
