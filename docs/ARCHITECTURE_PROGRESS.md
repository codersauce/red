# Architecture progress

The [system map](../almanac/architecture/system-map.md) routes changes to owners. [ADR 0010](adr/0010-subsystem-dependencies.md) records the dependency policy. The [task pool](ARCHITECTURE_TASKS.md) holds pending work and product decisions.

The batch records below describe the original work on `8a53255d` through
`6113faad`. Their commit IDs and platform measurements refer to that history.
The [integration with the Lua SDK](#integration-with-the-lua-sdk) records the
outcome after rebasing onto `80596d14`, which ships the bundled plugins in Lua.

## Baseline at `8a53255d`

- On macOS arm64 with rustc 1.99.1, `cargo test --locked --workspace --all-features --no-fail-fast` reported 4,541 passing tests and three ignored manual performance measurements. The command also ran the harness-free RPC target. The test profile used CI's `line-tables-only` debug setting.
- `python3 scripts/repository_inventory.py` counted 414 actions, 133 plugin requests and 13 bundled Husk plugins. The workspace contained 20 packages. The separate vendor and standalone smoke workspaces have independent checks.
- The initial Rust scan compared token sequences in 6,977 function bodies under `src/`, `crates/` and `tools/`, excluding test modules and test files. Reviewers traced callers in the editor, services and language/runtime before selecting candidates. Similar token sequences were leads for checking semantics.
- The top-level production graph had one cycle group containing 34 modules. Important reverse edges included `editing → editor` for mode, `session → editor` for registers, `lsp → editor` for instrumentation, `config → editor` for actions, and `highlighter → editor` for captures. Package analysis reached the VM for declaration generation.

## Completed batches

### Recovery and startup

Startup and recovery now share a set of normalized paths and physical file identities. Recovery keeps duplicate content in unnamed buffers and reports the IDs actually detached. Deriving warnings from those buffers removes two filesystem scans. An extended regression removed a hard link between reconstruction and reporting. It failed before the fix and passed afterward. One bounded read validates the open handle before and after reading and verifies the current path. Platform adapters own opening and fingerprinting. Workspace restore uses the same opener with its own size limit. Independent review covered all three platform branches. The focused session, startup, path and notification run passed 120 tests on macOS.

### Language-server dependencies

The LSP module now owns launch defaults, selectors and deserialization. Configuration re-exports its public types. Server routing and highlighting share extension normalization. Runtime instrumentation serves all consumers directly. The Husk checker and language server use one embedded declaration file. Review verified all 2,978 bytes against the previous literal and traced public imports. The focused run passed 444 tests. The source graph split into groups of 28 and 2, with LSP and terminal input outside both. The plugin workflow also watches the new defaults path.

### Husk tooling and package declarations

Analysis and the language server used the interpreter solely to derive package descriptors and declaration stubs. Moving those functions into the existing package crate removes their transitive VM and HIR dependencies. Runtime re-exports preserve the embedding API. The LSP still inspects Wasm descriptors through its direct Wasm dependency. Red shed an unused semantic dependency. Review compared 569 moved lines and checked feature selection. The five affected Husk packages passed 112 tests. The new workspace graph test checks normal and build dependencies, including optional and target-specific edges, for cycles and forbidden transitive dependencies.

### Document mutation and undo

Buffer now records replacements and replays a selected history transaction for file and embedded hosts. History owns branch selection and commits its cursor after the document applies the edits. The editor consumes the returned transaction ID, cursor and ranges for attribution, marks and notifications. This removes the buffer/history dependency cycle while preserving the public history methods. Review prompted the post-application cursor commit and migration of two tests that extracted history manually. The library and editing, movement, multi-cursor, textarea and architecture suites passed 3,996 tests with three manual benchmarks ignored.

### Full and partial terminal frames

Full and sparse redraws now use one source-row painter. Sparse updates visit only requested physical rows. Full updates retain image sealing, comment order and trailing fill. Highlighting owns capture order and original span length, used by the editor and picker. The picker shares its plain-row painter and match-style composition while retaining distinct preview and result roles. Diagnostics share severity colors with surface-specific fallbacks. Independent review caught repeated geometry work in the first version and verified the revised loop. The focused run passed 791 tests, including comparisons of complete styled frames. Three manual benchmarks were ignored.

### Workspace access and agent contracts

Workspace access owns lexical restrictions, sensitive-path checks, platform aliases, descriptor-relative opening and bounded UTF-8 reads. LSP still pins and revalidates its own write root. Inline context checks every component and filters NUL-containing text. Full-agent search retains its own grant and byte accounting. Snapshot reads share the physical path alias and retain their ancestor handling. Conversation metadata and the tool host trait now live with their respective contracts. Prompt and paste handling use common text normalization. Review traced flags and errors on each platform and found two additional duplicate checks, which were removed. The broad focused run passed 471 tests on retry and 209 tests exercised the final policy and paste changes. The first run exposed a conversation claim race tracked in the following batch.

### Private records and workspace claims

A duplicated descriptor kept a conversation claim alive after its owner dropped. The deterministic regression observed HeldElsewhere before the fix. Conversation and workspace session claims now use one guard that explicitly unlocks on drop. Diagnostic and conversation records share bounded reads and synced atomic replacement. Each store retains its keys, limits, schema and failure handling. Unix flags protect record and lock opens. Review identified a Windows compatibility issue with synced regular files, so the reader and writer retain the same regular-file policy while the lock uses stricter reparse checks. The final focused run passed 104 tests including the duplicate-descriptor regression.

### Window layout and operations

Window owns point and cursor-goal types. Layout, separator hit testing and drag spans share one partition calculation. Both split directions update the selected leaf in place. Closing and moving reuse the same detach operation, with balancing specific to closing. Percentage resize follows the active leaf to the outermost matching axis. This removed whole-tree cloning on split, duplicate geometry and recursive removal, and redundant window ID allocation on restore. Independent review checked ordering, inherited view options, tiny windows, clamps and public paths. The focused suite passed 200 tests with one manual resize benchmark ignored. A nested-close regression verifies the surviving ratio and focus.

### UI and plugin contracts

A picker item, a callback handle and a release descriptor travel between producers and consumers independently of the plugin runtime. The plugin contract owns these serializable values. UI owns the shared terminal buffer, Markdown layout, link parser, keymap hint and statusline styles. The UI graph has shed its plugin and command-palette dependencies. Independent review compared 37 definitions plus the moved renderer files, and checked public re-exports. The focused run passed 1,198 tests with two ignored manual benchmarks. A further 142 tests passed after making draft revision capture atomic at construction. CI filters and live documentation reference the new files.

### Actions and bindings

The action module owns the mutually recursive action and mapping types. Key bindings own visual inheritance and recursive classification. Selection motions extend the pure-motion set. Editing owns modes and persisted register contents. Theme layout and clipboard own their settings. Config, tutorial and editor re-export existing names. Review compared all 414 variants and 41 serialization exclusions, verified the disjoint 40 + 18 motion sets, and found two stale function pointers during the mapping move. After correction 508 focused tests passed. The top-level strongly connected group fell to 13 modules.

### Plugin requests and snapshots

The plugin host owns the typed effect queue, request vocabulary, search parameters and editor snapshots. The editor retains execution and live state capture. One request declaration now generates its allocation-free performance label. Public re-exports preserve the external injection harness. Independent comparison checked all 133 old labels against variant names and traced the dispatcher and snapshot schemas. The runtime has shed its production editor dependency. The inventory still reports 414 actions and 133 requests. The final focused run passed 680 tests.

### UI construction

Common constructors consume a surface or picker view. Editor supplies these borrowed inputs and owns adapters for context-sensitive dialogs. Cursor anchoring has one projection. Whole-terminal panels retain their separate height. Five UI test modules can now construct surfaces without a live editor or LSP. Independent review checked anchor offsets, lazy navigation, picker history and config. An external compile probe exercised the original typed constructor pointers, Box, Rc and nested reference calls. The combined UI and language verification passed 854 tests including the probe, with two ignored. The common constructors are generic over read-only sources. The specialized public constructors retain their exact signatures.

### Grammar loading and package inventory

Each configuration pass now loads one sorted inventory of validated active manifests for languages, keymaps and plugin entries. By-ID trust and companion operations consume the manifest from the same record validation. An explicit reload reads a fresh inventory. Grammar trust and target selection are independent of installation and UI. The highlighter owns query validation and incremental tree edits shared with indentation. Review checked 253 trust lines and 74 query lines against their original implementations, then identified four by-ID rereads. The real-source highlight fixture now anchors on its target import. The combined UI and language run passed 854 tests with two ignored. The source graph has one remaining cycle group of three modules.

### Detach protocol and startup

Session IPC owns the wire vocabulary, framing, bounds, endpoint and liveness checks. The updater checks for live owners without linking to editor startup. The headless server and client use that contract, and native and detached editors share runtime construction and ordered plugin initialization. Independent review compared definitions, codec and endpoint logic and verified the public imports. Documentation now describes IPC version 5. The focused run passed 123 tests and 40 more through detach, mouse, self-check and agent integration targets. The explicit library path scan reached zero cyclic groups.

### Architecture checks

The ordinary integration suite prints package and subsystem dependencies and rejects cycles. It also checks domain-to-host edges and raw replacement calls, including qualified macro input. Production logging and its macros now have one owner. Independent review compared the explicit path graph with macOS compiler-resolved references. Both found 64 owners and zero cyclic groups after the protocol split, down from one group of 34. Moving logging into its owner also exposed logging edges to the source check. Four architecture tests passed, including synthetic cycle, conditional import and raw-mutation cases. The ADR describes the scanner’s scope and limitations.

### Plugin activation

Installation treated every entrypoint as a manifest, and explicit reload treated every manifest as a source file. Two end-to-end package fixtures reproduced the failures. Both now use the same entry dispatch as startup and lazy activation. Source and package preparation share compilation policy, payload schema capture and one staged activation transaction. Package validation derives command capabilities in one pass. The bundled URI has one prefix. Review checked rollback, unchecked mode, declaration lifetime and existing path semantics. The plugin and asset run passed 515 tests. Automatic child-module invalidation is a separate migration in the task pool.

### Bundled source resolution and hot reload

Filesystem and embedded packages now traverse one module graph with separate storage policies. Their shared fixture compares parsed syntax, source, path and order. Filesystem resolution observes probes before access, including missing alternatives, bundle artifacts and external manifest dependencies. The registry polls the recorded stamps instead of reparsing packages every 250 ms. Metadata planning and reload use the same candidate. The polling fixture reproduced stale submodule commands, then verified replacement, failed-reload rollback, correction and creation of a missing module. Review added observation of referenced files and preserved lazy activation until the configured trigger. The shared resolver passed 68 focused tests, registry passed 38, and the combined package/plugin run passed 569. An earlier combined run timed out in eight gated Git scheduler tests. Repeating the identical command passed.

### Source coordinates and document edits

Husk analysis panicked when looking up column zero on the empty line after a final newline. An assertion reproduced the panic. The shared source model beside Husk AST spans now owns LF boundaries, strict UTF-16 conversion and file URI bytes. Diagnostics and analysis use a persistent line index. Agent and LSP edit batches resolve only requested endpoints in a forward scan, retain input error order, and share replacement application with different coincident-insertion policies. Workspace preparation consumes the same sorted edits in scalar coordinates. Picker, explore, completion and signature help use the common primitives. The buffer supplies coordinates to an LSP adapter. Review prompted sparse indexing to bound extra memory by edit count and reuse of the existing dependency-free AST crate. A parity test covers indexed, single and out-of-order batch lookups. The final focused run passed 293 tests.

### Build and release policy

The PR selector compares the base and synthetic merge trees with zero-terminated paths and treats renames as deletion plus addition. A temporary Git fixture exercises mixed documentation edits, source deletions and moves. Complementary Cargo package selections cover the workspace, including search. Standalone Husk derives its resolver and dependencies from the main manifest, replacing the hand-maintained workspace copy. The host schema guard compares call identities and introduction versions against the published stable release and checks the single pending change entry. Review surfaced the draft period between tagging and publication. GitHub and offline checks both passed against Red 0.12.0 / host 0.22.0 with 0.23.0 pending. Thirteen Python policy tests, the standalone smoke, thirteen filtered Red/search tests and links in 205 Markdown files passed.

### Language formatting

A native Engine fixture exposed an inconsistency after a named capture. The parser synthesized a position for the capture, the interpreter kept its implicit argument cursor, and the checker advanced past the numeric argument. One AST method now determines each position. Literal format, print and println share the parser and the semantic rule. Validation checks bounds across mixed placeholders and accepts both integer widths supported by the runtime. Review led to inverse type, missing argument and wide integer cases. The empty-declaration analysis path uses the same pipeline as embedders. Eighteen focused tests passed, followed by all eleven native language fixtures.

### Runtime preferences

An action test on an isolated config path reproduced a plugin theme save writing to the default location. Startup and live selection now use one loader, and browser and plugin selection share preparation, commit, notification and rollback. The public standalone persistence functions remain available. Theme, statusline and consent writes use a TOML document and atomic replacement. Layout serialization comes from the layout types. Settings retain unrelated comments, uniform CRLF, symbolic links and target permissions. Like existing browser writes, replacing the target changes its inode and leaves hard-linked aliases on the old contents.

Review added write access checks, the existing statusline icons subsection and competing writer tests. Locking the target itself passed on macOS but failed replacement on Windows 11. Each edited config now uses a persistent hidden sibling lock next to its resolved target (`.config.toml.red-lock` for the usual name). A contending Red writer receives a retryable error. An absent target is published only if still absent. The focused macOS run passed 265 tests. The Windows rerun passed 126 configuration, theme and tree tests including both failures from the earlier design.

### Workspace discovery

Refreshing an active Neo-tree query let an older matching result update the panel. A real plugin callback fixture reproduced the problem. The editor now retains one recent root and gives each worker an immutable root with one lazily filled index. Invalidation detaches that slot, so workers finishing late cannot refill the active cache. A failed walk can retry and another editor always owns its own slot. Retired allocations drop in the background. Tree and picker share path creation and ignore-file detection, with their distinct sorted and streaming policies. Mutations invalidate both indexes. Ending a watch retires the tree slot. Neo-tree tracks the returned request ID for its current search. Review caught a close-panel change that would unnecessarily invalidate the picker. The final focused run passed 113 tests with two ignored benchmarks. Windows also exercised discovery and callbacks.

### Lexical rules and capture locations

Lexing café panicked at a continuation byte. Tokens now take their end from the UTF-8 cursor for complete and incomplete input, including unrecognized scalars. Leading and trailing trivia share a scanner with explicit newline ownership. One spelling table produces the keyword lookup and ordered completion list. The parser uses the lexer's decoded scalars and original byte ranges inside strings. A second fixture showed the semantic reference map pointed into the preceding text and omitted a repeated capture after Unicode and escapes. Named arguments now carry exact identifier spans with file attribution and record each source occurrence for hover and rename while evaluating one argument. Review traced these spans through the language server and compared keyword order, malformed literals, escapes, operators and comment placement. All 226 lexer, parser, checker, analysis and language server tests passed.

### Numeric protocol contracts

The nine numeric LSP enums declared every wire number twice. One declaration now generates both conversions with the existing Serde behavior and error text. Capabilities that advertise every supported value use generated catalogs. The symbol catalog also provides the labels sent to plugins, with the established Unknown fallback. Independent review compared all 66 values and five capability lists in order. Tests round-trip each complete range and reject values just outside it. The focused symbol and contract run passed 33 tests.

### Transport framing and connection ownership

Detach, RPC, Codex, LSP and plugin companions now use one async bounded line reader. Each protocol retains its delimiter, final EOF and size policy. Codex drains an oversized response while retaining its request ID and full size. Four LSP senders use one byte-counted frame writer. Line-delimited JSON encoding and completed writes are shared. The independent synchronous Husk language server limits header reads before allocation. Fragmented and Unicode fixtures exercise the boundaries.

Review found that draining an oversized companion progress line could leave an old terminal reply on a reusable stream. A companion call now owns its process until it receives a matching terminal response. The timeout covers writing and reading, and only a synchronized stream returns to the pool. A child-process fixture checks a structured application error, progress and success, oversized progress, a valid final unterminated response and cancellation. The revised focused run passed 117 tests.

### Agent pane transitions

A unit test reproduced a discarded retry lending its old transcript to a fresh prompt. Pending and dispatched prompts now own their wire payload and pre-dispatch transcript. Discard, interruption, completion and replay retire or transfer them with the prompt. Review supplied a chained retry case where the next follow-up recapped an optimistic prompt twice. Dispatch now restores the original tail before committing its visible line. The state machine has one idle representation and borrows event text.

The pane host owns intent translation, effects and snapshot publication. The mock transport in the plugin harness exercises that same adapter. Removing the generic transition trait and per-result effect cloning also keeps idle polls from rebuilding all queued prompts. A failed publication retains the pending effects. Review checked request order, including callbacks issued during publication. All 41 selected pane and bundled Agent tests passed.

### Recovery generations

With a valid alternate slot, rotation could overwrite a snapshot from a newer Red. Tests reproduced that loss and a competing writer entering the same rotation. One generation selector now validates snapshots from a path or an already pinned directory, preserving supported-backup recovery. Before discarding a slot it checks for a newer version even if the JSON shape has changed. The backup check stops at the version field. If a larger file exhausts the inspection budget it is preserved. A persistent `.snapshot.lock` inside the pinned namespace protects each transaction through sync and cleanup. The caller receives its new generation only after publication. Schema 2 and legacy locations are retained. Review distinguished recovery from rotation and prompted an artificial EOF case. All 63 selected recovery, storage and snapshot tests passed on macOS.

### Values at host boundaries

The VM now owns conversion of runtime values. All 55 Red host JSON references use its data projection, which unwraps nominal options and maps opaque handles to null. Tagged JSON and log text retain their distinct representations. One structural encoder moves nested payloads into their maps. Owned host and member inputs use one decoder with separate scalar cache policies to preserve heap accounting. A collision regression covers that boundary. Numeric coercion, nominal option construction, join, character lookup and scalar slicing now serve Red and the interpreter. Strict IDs and special user-facing text remain adapter policy. Review caught an extra nested serialization and a possible cache eviction across member reads. The selected value run passed 62 tests. The hardened runtime and facade suites passed 87.

### Filesystem primitives

One Unix open operation owns no-follow flags, descriptor conversion and single-component validation. Child creation reopens and validates the result after a competing mkdir, with workspace-specific checks before creation. Session reads and directory creation use one traversal that pins only the ancestors needed for later parent components. LSP retains its stricter relative-component policy. Both use the same Unix metadata fingerprint. Red's bounded regular-file consumers share the initial-size and growth checks while preserving their respective errors and text policies. Namespace validation now has one owner on Unix and Windows. Review traced the descriptor and path rules. The focused run passed 122 tests, including replaced ancestors, descriptor retention, snapshot rotation, LSP resource edits and workspace grants.

### Compiler orchestration

Single scripts and resolved packages had independent declaration, checking, lowering and finalization paths. A compiler now builds one immutable artifact from a sequence of source units. Trusted declarations can be borrowed when there are no external descriptors to add. The script preserves its parser diagnostics and early semantic reporting. Packages accumulate ordered per-module diagnostics and reject duplicate functions, while unchecked legacy scripts retain last-definition lookup. Concrete and default methods share receiver synthesis and lowering. A resolver carries call indexes through HIR. Functions, frames and closures share their immutable import scope, including a shared empty scope for wrapper calls, and use the same path lookup in compiled and legacy dispatch. Independent review traced precedence and checked logical heap accounting and annotation order. All 87 runtime and embedding tests passed.

### Editor saves

A late formatter response rewrote the destination after a successful forced save. For a newer destination, rollback could also restore the superseded filename. The save module now owns foreground preparation, asynchronous completion, retry and identity rollback. The pending edit owns its save continuation. A successful write retires earlier saves for the same buffer, including stale error feedback. Deferred completion checks both ID and URI and works by index. Insert transactions resume on every preparation exit. Write-all shares the pending check, and agent saves retain their secure write policy while sharing notifications. The public buffer save methods use one writer.

Review checked forced saves, scratch handling, occupied destinations, deferred quits, fallback notifications and history path updates. A regression covers late results to the same and different destinations, followed by a stale error. One formatter-initialization fixture failed on the first batch and passed 30 individual repetitions. Its server now waits for the release file's contents as well as its creation. The final focused suite passed 97 tests and the editing, LSP save and lazy attachment integration suites passed 588.

### Import resolution

A package imported two functions from a declared child with a grouped relative use. Checking succeeded, then native compilation could not resolve the call. The AST now describes explicit import leaves and resolves crate, self and repeated super anchors. The checker and compiler consume it. Registered roots keep precedence over an unanchored child. An explicit self path selects that child. Unchecked host imports without a local module declaration retain their previous lookup. Independent review traced declaration sources and legacy call ordering. Regressions cover grouped calls and root collisions in checked and unchecked packages. The combined language and runtime run passed 222 tests.

### Lexical bindings and closure capture

A native closure using an else-if-let arm tried to capture the arm's binding from an unavailable outer cell. An Engine fixture reproduced the runtime error. The lowerer now binds declarations in lexical scopes and records a reference in each closure between its use and its definition. It assigns stable IDs during lowering, removing the binding prepass and both recursive capture walks. Conditions, initializers, loop inputs and sibling arms see the enclosing scope. Logical slots remain interned by resolved name within a frame depth. Review found unchecked shadow, global lookup and recursive-initializer cases and prompted fixtures for all three. An untyped recursive closure can capture its reserved cell. A same-named local in another frame has a distinct slot. Sibling blocks at the same depth retain the existing slot-reuse policy, a separate lifetime issue for escaping closures. The language run passed 223 tests, with a 254-test Red plugin run during development.

### Numeric semantics

A real Engine call subtracted adjacent i64 values above 2⁵³ and returned zero. The callee's shared module scope now selects the arithmetic policy. Native operators use the same typed integer family as the standard library, including checked division, remainder, negation and compound assignment. Ordering compares integers directly. Operand types flow from the checker into HIR, with i64 as the native untyped fallback. The legacy plugin profile retains its floating-point conversion and checked division. Native float operations and boolean casts agree with checking. The parser recognizes the signed minimum and reports out-of-range literals at their source span. Independent review traced profiles through host calls and closures and flagged inherited methods as the next source of missing resolution metadata. The 291-test run includes wide precision, narrow overflow, source diagnostics, signed boundaries, primitive casts and the legacy profile.

### Adapter build workflow

The Windows and Unix build flows repeated source preparation, dependency resolution and locked fetch. The CLI now captures the expected selection before compiling and the resolved lock after fetch. It validates both files again, reads the expected artifact inside the build directory, componentizes it and verifies its exports against the original selection. Both adapter commands receive one verified build. Platform launchers retain their individual isolation and resource controls with a common timeout/output monitor and child cleanup on errors. The package, extension and CLI readers share size checks on the opened file and bytes read. Review covered offline flags, platform behavior, limits and changed/grown reports. All 64 selected CLI, package and bundle tests passed.

### Multi-cursor editing

Ctrl-N twice, Shift-$ and two Tabs changed the active coincident cursor from 2/2 to 1/2. Overlapping deletes removed one extra character. Both failures were reproduced through actual key events. A selection set now stores candidates once and indexes selected occurrences, preserving identity across projections. Insertion, deletion and paste share one ordered plan that consumes each source scalar once, borrows repeated replacement text, retains unmatched block segments and applies edits backwards in the existing undo transaction. Placement retains the distinct cases for typing, selecting and linewise paste. Backspace handles graphemes and complete line endings. Pasted cursor locations resolve against the resulting document.

Review prompted coverage of multi-scalar clipboard text and overlapping graphemes in seeded search. Seeding scans the current line. Matching walks the document in order without scalar or boundary tables, advancing to the next possible boundary after a partial cluster. Tests cover decomposed words, joined emoji, regional indicators, replacement, and undo. The suite passed 70 keyboard tests and 15 selection/unit tests, followed by 26 focused tests after optimizing long whole-keyword misses.

### Trait method specialization

A method inherited by both a narrow and a wide record used the same untyped width for both. The narrow fixture returned 4294967294 on overflow. The AST now owns receiver parameter synthesis. The compiler reuses the populated semantic environment to infer each native inherited body with its concrete receiver and consumes separate per-body span maps. The fixture now reports a source-aware narrow overflow and preserves the wide result. Legacy and incompletely typed defaults retain their previous lowering, with an i64 fallback where the operand width is unavailable. Review checked isolation of the maps, required methods and external overrides. All 225 selected tests passed.

### Package publication

A selection mismatch in build-adapter left a new Cargo.lock on disk. The publication regression reproduced it, and inspection found duplicated rollback in adapter installation. The package now owns atomic file publication, no-clobber creation, a writer claim and a journal of completed changes. Project creation and both adapter publication paths use it. Existing matching bundles are retained. Lockfile refresh skips a byte-identical record and checks the current disk-backed manifest and resolved inputs before replacing a stale record. A competing Unix writer sees the directory claim, and Windows uses an exclusive delete-on-close claim. A failed directory swap retains its prior extensions if rollback itself fails. Installation and reuse validate the same bounded report. The extension bundle owns digest calculation.

Review traced CLI lock updates from run, check and test, correcting a bypass, and checked initialization, concurrent writers, permissions and rollback. The final CLI, package and extension suites passed 67 tests, including changed selection, stale resolution, failure after a successful mutation and competing publication. The claim serializes cooperating writers. The journal provides error rollback during the process lifetime.

### Detached editor ownership

With explicit approval to remove the two public Rust exports, retired HeadlessOwner and serve_connection. Their editing, snapshotting and protocol loops were only called by fixtures. DetachedEditorCore and serve_editor_session own production editing and the authenticated session. The private connection handler accepts a duplex stream in tests and the Unix socket in the CLI. HeadlessClient still supports ordered byte streams. The wire version is 5. External Rust code using the retired prototype needs to construct a DetachedEditorCore and use the session API.

The migrated tests check bounded paste, Unicode input, cursor and style payloads, background changes delivered by heartbeat and revision-aware reconnect. The Unix test now disconnects during a partial paste in insert mode and delivers a final chunk immediately after reattachment, so an intervening key cannot mask leaked state. Independent review checked production IPC behavior and prompted that coverage fix. The initial detach suite passed 45 tests, and the combined UI and detach run passed 698 with two manual measurements ignored.

### Language-server bindings

A rename inside the second function returned six edits, including the first function and an unrelated enum pattern. The semantic checker maintained three parallel maps and the analysis layer walked a subset of statements again to infer definitions. One stack of typed lexical bindings now owns shadow ordinals, source declarations and uses, with scopes for closures, branches, loops and match arms. The compiler retains its executable spelling. The language server uses file and declaration offset for local identity, discards foreign signature spans, distinguishes real parameters from synthesized receivers and expands shorthand fields when editing a binding. Removed the separate definition walker and the duplicate parameter entries. Preparation returns the queried UTF-16 range. The lexer supplies identifier boundaries to the parser and server.

The request-level regression checks exact edits across functions, initializer shadowing, a closure, an emoji and a named format capture, a comment and an enum field. Review found synthetic receiver hover, name collisions with modules, source provenance and fallback issues. These were corrected. Navigation retains its historical non-local name fallback for unindexed methods and imports. A complete cross-module rename index needs additional global identities. The language-server, analysis, semantic, parser and lexer suites passed 227 tests. Including embedding raised the final run to 299 passing tests.

### Popup geometry and frame styles

Private frames now own border, title, actions and bounds. Each borrows its widget’s theme at draw time. Removed the extra owned theme, repeated style snapshots, unused borderless mode and test-only string footer. All surfaces select the dialog or popup role, including the release-notes background treatment. Hover and diagnostics use the same layout on construction, theme change and resize. Pointer checks use the frame bounds. A new cursor-anchored layout follows a moved split while source-anchored overlays retain protected rows.

A theme change grew a diagnostic popup from 7 to 10 rows by adding its offset twice. Independent review identified a second failure when shrinking a bottom split from 80×60 to 80×16. Both regressions failed before their respective fixes. The viewport now uses the window content origin independently of wrapped display rows. Focused UI and resize checks passed 686 tests with three manual measurements ignored. All three wrapped-cursor checks also passed with wrapping explicitly enabled.

### Conditional module selection

A package with mutually exclusive public implementations of value failed compilation with a duplicate function name. Only the checker had selected enabled declarations. The source AST now owns predicate evaluation, borrowing untouched syntax. The package selects reachable modules parent first and derives exports from their selected top-level items. Native checking, lowering, test discovery and the entry signature agree, including unchecked compilation. Raw syntax remains accessible. Legacy executable profiles retain their historical full source surface.

Analysis rebuilds the package surface from parsed documents and updates importing documents when flags or unsaved exports change. Reload prepares a new set before publishing it and preserves overlays at version zero. Reanalysis reuses parsed syntax and line indexes. Disabled source is excluded from semantic navigation and textual fallback. The server accepts initial flags, republishes affected diagnostics, and checks exported signature names against the descriptor identifier contract. Independent review prompted the diagnostic notifications, inactive-range and export validation cases. The seven affected Husk suites passed 308 tests.

Selection is defined for top-level source declarations in the resolved physical graph. All declared files still need to exist and parse. New files enter the graph on disk refresh. Trusted host declarations and nested member attributes retain their previous semantics.

### Native grammar approval

An eight-thread fixture failed when updates raced in the approval record and cache writers reused one temporary filename. The store now claims its own persistent .trusted-grammars.lock for the short read/modify/write operation, including the first approval by configuration. Explicit and exact package approvals inspect the entire requested set before committing. Ordinary approved reads stay lock-free. The cache stages the same inspected, bounded bytes in a unique file, publishes without replacing a peer and verifies the installed digest. The shared regular-file reader and synced record writer preserve user configuration directory permissions and Windows synced file behavior. The cache itself is private.

Independent review checked first consent against replacement of approved contents, revocation, file provenance, Windows reparse handling, shared record writes and cache permissions. The focused suites passed 30 tests. The persisted JSON still keys approvals by the historical canonical path spelling and SHA-256 digest.

### Plugin installation and removal

Installing a local directory into its own managed slot could delete its manifest while swapping in the record. The fixture failed during the final load, after its checkout had already been replaced. Local, GitHub and catalog preparation now produce one installation plan with unique temporary paths. Activation claims the package store, checks ownership, publishes, reloads the installed manifest and finally grants optional grammar approval. Updates compare their original record under the claim and preserve concurrent enablement changes. A checkout and an unmanaged directory are protected. Removal checks its record and journals both the installation and any explicitly purged data. Record loading validates schema, directory name and plugin ID at deserialization.

Red and the standalone Husk installer now use the same package directory journal. It retains backups across validation, restores them on failure or unwinding, and reports cleanup errors after commit. Local grammar downloads stage separately with a claim on their shared destination across configuration roots. Executables and grammar downloads use prepared files and checked directories. A cancelled local preparation can leave empty cache directories. Contending publication returns a claim error. The claim covers cooperating publishers and the journal handles live-process failures.

Read-only review checked marker ownership, stale updates, cleanup, filename semantics, trust ordering and multi-root publication. Tests cover retaining the local checkout, refusing unmanaged destinations, disable/remove between preparation and activation, invalid identifiers, and restoration after grammar rejection. Final focused runs passed 53 Red and 61 standalone tests.

### Agent callbacks

The Git commit-message plugin could remain waiting indefinitely if the bridge ended outside its polling branch. A real plugin callback on a bounded mock channel reproduced the missing reply. A typed request registry now owns model, session list, preview and commit callbacks, registers only after successful enqueue, and settles an ID once. Teardown drains all pending kinds with their protocol-specific error fields, even if another callback fails. Removed the four sets, per-kind submit/complete paths and second poll-only drain. The model catalog keeps its camelCase fields.

Independent review checked bridge selection, metadata-only session behavior, late results and the exact error shapes. The early-stop test repeats cleanup and observes one reply. The focused agent and commit suites passed 61 tests.

### Type spelling

A public singleton tuple returned across a package boundary became a scalar in its declaration stub. A matching function-valued trait bound was rejected because the checker spelled it differently at the bound and implementation. Both failures reproduced before migration. Parsed types now implement Display for HIR, hover and symbol detail. Inferred types and parsed types share tuple, application and function syntax, preserving the singleton comma and full parameter/result lists. Trait keys share the same spelling with the opaque impl marker omitted within bounds. Descriptors write tuple syntax into their existing output buffer. ABI hashes and WIT retain their own representations.

Independent review checked the inferred and declared keys, the singleton descriptor and allocation behavior. Focused tests passed 212 cases, including executing tuple access through a real package and rejecting a mismatching function signature.

### Artifact retrieval

The grammar download and GitHub release notes could buffer bodies larger than their consumer limits. A single response reader now checks both declared and received bytes before delivering each chunk to a buffer or a file. The updater streams the signed archive to disk with its exact expected size and verifies the digest. The catalog validates the archive once before extracting it. Downloaded and bundled grammars share the trust store’s 64 MiB ceiling. Manifest and catalog validation share release URL, repository, relative-path, language ID and checksum rules, with the catalog discovery URL retaining its distinct source policy.

Review found the release-notes caller, a repeated archive hash and a missing streamed-response test. A focused run caught a changed RPC path diagnostic, which was restored. The final 92 cases include sized and unsized local HTTP responses at the limit and one byte over, installation, trust, updater and release notes.

### Intrinsic methods

A String.try_into call type-checked and then failed because the runtime required an integer receiver. Snake-case array callbacks failed inference despite having runtime entries. Both regressions reproduced through the native Engine. The checker now infers conversion targets and records the receiver once, including literal and computed receivers. Parse and try_into use the static TryFrom operation selected by receiver and target from the intrinsic catalogue. Array callback parameter and result shapes follow the operation, including all registered aliases. Native arity checks use its descriptor. Iterator inference retains its own protocol.

Review checked nested inference, target metadata, legacy sorted-array behavior, exact numeric conversions and error shapes. The six affected suites passed 246 cases, including signed/invalid/overflow text through all three entry points, both name styles, inferred literal and trimmed String receivers. General user-defined conversion dispatch and validation of every callback body require broader type-system work.

### VM and REPL lifetime

A two-parameter call limited to one cell failed its second bind and left one live object consuming 176 bytes. A REPL session exhausted a two-object limit on repeated calls returning a scalar through a temporary closure. Both failures reproduced. Named and retained calls share argument binding and frame finalization, with ref-mut receivers kept as aliases, budgets returned to the caller and source frames attached on error. Heap tracing follows one generation’s closure edges and visits shared containers once. The REPL collects from its persistent live bindings on the staged VM before executing a fragment. Embedding calls use the same host and owned-value boundary checks.

Independent review found the REPL bypass and a stack cost from wrapping recursive execution in a closure. Splitting setup and finalization reduced the resident named and closure wrappers in inspected arm64 debug builds. The seven focused language suites passed 334 cases, including live-cell totals on partial failure and persistent-closure survival.

### Parser recovery and declarations

A file missing its closing brace was accepted. An unsupported character could terminate parsing before subsequent items, and a trait accepted an extra parenthesis. The parser now uses a true end sentinel, reports unclosed strings and bodies, and shares member-list recovery, method signatures, parameters and conditional statements. REPL classification consumes one token stream and the parser’s actual diagnostics. Malformed extern members advance the cursor before retrying. The lexer owns the legacy JavaScript boundary scan, so quotes and comments within a raw block cannot consume the following Husk declaration.

Independent review found an extern recovery loop and a raw JavaScript URL that masked the outer closing brace. Both have source regressions, including a following declaration, escaped quotes, an incomplete string and an invalid character between items. Seven affected suites passed 334 cases. Full JavaScript syntax remains outside the host language, including regular-expression parsing in raw blocks.

### Prepared edits and window views

A formatter interrupted insert mode and the next undo deleted only the second typed character. Editor and agent LSP edits now share attributed batch mutation, resume insert groups, restore a stable buffer view before async work and publish by target index. RPC, shell filters, file watching and bulk writes use the same view restoration. Window projections share a copy-on-write jump list. Agent previews reject duplicate physical targets, check their original text, and resolve retained buffers by stable identity.

Review led to two further reproduced corrections. The previous-context mark landed at row 4, column 3 after an insertion instead of row 5, column 0. It now rebases with ordinary jump positions. Adjacent edits temporarily formed a CRLF and corrupted first the result and then the undo replay. Scalar range normalization preserves neighboring line-ending bytes and history replays its recorded absolute start and pre/post images. The regression checks apply, undo and redo. The combined focused suites including movement, workspace edits, windows, RPC and runtime passed 546 cases.

### Callback identity across reload

An old plugin’s teardown and its replacement’s activation both received request ID 1. The regression demonstrates that the old response could consume the new callback. The host now owns request, picker and composer sequences outside the three staged policy snapshots. Allocations check live registrations on wrap, and abandoned staged work can leave gaps in opaque IDs. Both picker and composer handlers validate ownership through one decoder. Event delivery shares one listener traversal with explicit isolated and fail-fast behavior.

Independent review traced each issuance site, reload order, rollback and listener ownership. The regression verifies distinct IDs, rejects the retired callback and observes the replacement’s print. The combined runtime and editor run passed 546 cases.

### Native call targets

A helper referenced inside a package child returned the root function’s result. The regression returned 1 for a local answer of 2. Native finalization now consults the defining module for bare helpers and associated functions, with explicit imports, registered roots and anchored paths controlling qualified resolution. The checker accepts a function sharing its module’s name. Legacy script lookup keeps its profile-specific order. Independent review identified the associated-function counterpart, now covered by the same fixture under checked and unchecked execution. The focused runtime, semantic and embedding suites passed 233 cases.

### Incremental highlighting

Three paths independently shifted byte captures and republished the cached source. Cache reuse now computes the edit once, validates eligibility for the exact language and any nested grammar, shifts complete captures with checked offsets, and publishes tree sources and styles together. Direct and fenced Husk use one region-relative token predicate. Git commit lines keep their independent line highlighter. Partial capture overlaps and changes in syntax or injection policy still take the full parse path.

Independent review checked custom definitions, token boundaries, protected fences, nested cached sources and finite cache budgets. The 139 focused tests compare incremental output with fresh captures and cover parse counts. A subsequent 386-case run covered the final checked-boundary adjustment.

### Inline markers

Agent outcomes and change summaries had separate implementations for replacing markers, retaining identities and invalidating layouts. Their two distinct source-selection rules now produce ordered marker descriptions. One indexed reconciliation keeps existing order and IDs, compares anchors before generating a UUID or fingerprint, appends new markers in source order and invalidates the affected buffer layouts together. File status and summary labels reuse the already resolved source. Independent review checked exact/modified/detached behavior, hidden entries, stale state and duplicate origins. The initial 209 inline cases and combined 386-case run passed.

### Installed and vendored language inputs

The language server retained its initial extension declarations across package changes. Its dependency loader and CLI installer had separate manifest, lock, bundle and report validation. The package now owns bounded file readers, constrained bundle resolution and lock identity checks. The extension bundle materializes its inspected manifest and component bytes in a new directory. The CLI stages those bytes and the verified report, then validates the published package. Analysis can load the physical source graph independently, including while a locked extension exists only in the vendor tree. Source saves and watched metadata refresh the extension surface. The server caches decoded interfaces by full manifest and component digest, enriches documentation from the current bounded report and publishes generated stubs atomically.

Generated files and user overlays have distinct lifetimes. Reindexing drops stale generated documents, preserves unsaved version-zero user revisions, and ignores late client updates to retired stubs. Red watches the lock, extension manifests, reports and component artifacts for Husk servers. The warm-cache regression changes only minimum_husk, checks removal and diagnostics, and restores the original extension. Independent review checked confinement, identity, optional reports, fallback, reuse and memory ownership. The final seven language suites passed 193 cases.

### Source formatting

The formatter trimmed and reindented lines inside a multiline string, changing its value, and rescanned the token stream for every line. One forward token traversal now preserves physical lines inside string literals and opaque JavaScript blocks. Raw braces in such blocks do not change outer indentation. Whole-document and range formatting consume the same output. The failing fixture verifies exact whitespace, CRLF, partial string contents, subsequent indentation and idempotence. Independent review checked both protocol paths. The formatter regression passed in the 193-case language run.

### Registered root fallback

Review of native call precedence identified a corner case where a registered module and a local type share a name. The resolver now checks exact registered callables before the scoped fallback and keeps the original scoped candidate when the registered module lacks that member. The focused package suite passed within the 193-case run.

### History panel layout

History drawing, hit tests, reflow and scroll limits calculated their own list and detail geometry. One layout now supplies both rectangles, the visible items and the narrow/wide policy. Clicking an unpainted row cannot select a hidden item. Static picker replacement uses one reset path with an optional preview root. Widget imports used only in test modules are now scoped there.

Review checked title, body, keyboard, scroll bounds and both mouse regions. The combined UI, registry and filesystem run passed 414 cases with two manual tests ignored.

### Workspace file operations

An integer range at its maximum endpoint panicked while expanding a filename. Character ranges checked their limit only after allocation. One checked progression now enforces the existing 256-entry budget while preserving spelling, padding and step behavior. Transfer and removal share validation of requested paths and their resolved directory entries. The final symlink is the manipulated entry. Copy stages an independent sibling and uses the same exclusive rename primitive as LSP on supported Unix hosts, with a Windows move implementation. Candidate aliases cannot target the workspace root or make recursive copies enter their source. Trash restoration normalizes original entry keys.

Delete and trash validate the selection before mutation, and reconcile confirmed removals and open documents after partial failure. The existing public plugin payloads retain their shape. Tests exercise boundary ranges, aliases, child selection through a symlink and a deterministic failure partway through a directory removal. Independent reviews checked leaf symlinks, key spelling, no-clobber semantics, partial documents, Windows restoration and root identity. The 41 focused tests passed and the 162-case release/filesystem run also passed. The filesystem API is path-based for directory mutations. Other operating systems outside Apple, Linux, Android and Windows retain best-effort collision checks, and externally racing path changes require stronger directory pinning for full protection.

### Release health

The installer and updater use the self-check exit status. Its original condition caught quarantines while the release smoke test required every bundled plugin to be active. The registry now supports explicitly eager validation through the normal dependency-ordered activation path. Self-check requires a nonempty active set and reports the failing plugin and diagnostic. Ordinary startup keeps its lazy policy. A fixture confirms the same plugin is pending after normal startup and active after eager validation. Build and smoke jobs reference one release matrix and read the selected tag from a job environment variable. The external checks also support artifacts built from earlier tags.

Independent review checked the activation path, existing command output and platform matrices. The 162 release/filesystem cases passed. Actionlint 1.7.12 caught an empty environment block while migrating the tag. It was removed.

### Target-specific compilation

Workspace Clippy identified an unnecessary parser branch after the declaration migration. The Windows cross-build identified Unix-only test helpers and an import, a Linux process decoder used by macOS tests, and deprecated integer constants in the patched terminal dependency. The items now carry their actual target conditions, and the vendor uses the current equivalent associated constants. Strict local workspace lint passed. Cross-target verification is recorded with the final checks.

### Source provenance

The final clone scan identified repeated path stamping in ordinary and external methods. Lists, parameter bounds and implementation members now recurse through their own SetFilePath implementations. A grouped import leaf, supertrait, trait definition and external property receive the declaring file path alongside their children. The parser fixture checks the imported leaf, trait and bound, and method parameter. Independent review traced parameter attributes, bodies and inherited locations.

### Remaining domain policies

The final source scan identified equivalent traversals within five owners. One table merger encodes ordinary settings, recovered bindings and nested actions, preserving invalid-key recovery and replacing complete actions. Notification counts share the six state predicates across all, inbox and task filters. Both public line setters use the buffer’s scalar replacement and retain their individual newline policies. LSP document publication shares route lookup, open fallback, ordered delivery and first-error propagation for full and incremental changes. The plugin registry settles failed callbacks through one structured diagnostic and owner-specific quarantine path. The RPC picker retains its transport lifecycle.

Independent review traced each original branch and payload and checked the malformed-value and failure cases. The focused domain suites passed 341 tests.

### Call hierarchy

Incoming calls listed a function whose only mention of the target was in a comment and a string. The real caller was an implementation method whose symbol covered only its name. The checker now records named calls by their enclosing declaration, retains its selected method definition when available, and preserves local source provenance. Analysis groups real source sites into call edges, consulting active modules, explicit imports and verified generated dependencies. Prepare, incoming and outgoing requests use that index. The server formats ranges through the caller’s line index.

Independent review checked implementation and trait spans, inherited method selection, active roots and generated interfaces. The protocol fixture selects a method on a typed receiver, observes both real calls in each direction, and excludes quoted names. The final language run passed 313 tests. The index describes named calls. A unique name is a recovery heuristic where analysis lacks a definition. Indirect calls through function values and complete cross-module identity require a richer index.

### Unsaved document identity

On Windows, the language server failed to republish diagnostics for a new file after flags changed. The file URI yielded an ordinary drive path. The workspace used a canonical verbatim path, and the missing leaf kept the old spelling. Lookup, update, close and dependency-stub installation now resolve the closest existing ancestor and extend it with ordinary missing components. A missing bare filename resolves through the current directory. Unresolvable parent components and other filesystem errors propagate. Close verifies workspace containment before reading the source.

Independent review identified the bare-name and unresolved-parent cases and reviewed the corrected implementation. The new fixture edits a nested, never-written document through two spellings, closes it, and checks that the missing directories stayed absent. All 24 analysis and protocol tests passed on macOS, Linux and Windows, including the original flag-change regression.

### Portable validation inputs

The first source-free test runs exposed assumptions about checkout paths and the host release target. Git refresh and theme tests now load the bundled assets through the product’s catalog. Diagnostics and indent tests include their intended JSON fixtures. The indent command and its fixture share a parser. Release selection calls the supplied archive resolver after its stable-version checks, so a fixture can name its own archive on any build target. The release client supplies the same production resolver. The Windows symlink fixture recognizes a missing OS privilege by its native error code.

Review checked the inputs against their product and checkout equivalents and confirmed the updater’s lazy lookup. The focused macOS run passed 28 tests. Both test guests passed the affected release, theme, indentation and diagnostics checks. Linux also passed the eight Git refresh cases. The Windows guest lacks symbolic-link privilege, so the final guest runs explicitly filter the symlink case. Four external plugin example tests require the source checkout and run on macOS.

### Exploration worker lifetime

A Windows suite stalled in the project-index input test. With a 500 ms delay before the real Git process on Linux, dispatch took 560 ms and failed its 200 ms assertion. The worker held the test hook’s global mutex while waiting at a barrier. Panic cleanup tried to acquire that mutex, and the process needed a timeout after 12 seconds. The exact timing trigger in the original Windows run was unobserved.

The editor reserves a progress notification and snapshots the initiating buffer. The worker discovers the repository, applies the file-parent fallback for named buffers, and scans. An unnamed buffer uses the captured working directory and requires a repository. A missing root now reports its original message through failed progress after dispatch. The test’s one-shot channel belongs to the individual worker. Unwinding drops the sender so the worker exits.

Independent review traced both root policies, the public synchronous lookup, duplicate commands, worker failure and notification cleanup. The same delayed-Git invocation passed its input deadline and completed the scan in 2.28 seconds. The Linux suite also passed. The timing assertion measures command dispatch and remains sensitive to machine load.

## Verification at `c8bc9c70`

The last code revision includes the project-index worker fix. The work began at `8a53255d`. Three independent review agents traced editor, service and language/runtime callers. They reviewed migrations and failure cases read-only. The batch entries above record their findings and the tests run after corrections.

| Measure | Baseline | Last code revision |
| --- | --- | --- |
| Largest cyclic group in the Red library | 34 top-level modules in one group | No cyclic groups |
| Same explicit-path survey of the library | 57 owners, 213 dependencies | 67 owners, 253 dependencies |
| Local Cargo workspace | 20 packages, acyclic | 20 packages, acyclic |
| Semantic inventory | 414 actions, 133 plugin requests, 13 bundled Husk plugins | 414 actions, 133 plugin requests, 13 bundled Husk plugins |
| Function bodies in the production token survey | 6,977 | 7,190 |

The checked-in architecture test prints the adjacency lists. Its broader syntax traversal found 67 library owners with 265 edges and 20 local packages with 55 edges. It checks cycles, transitive package boundaries and raw document mutations. A separate survey of compiler-resolved paths in the macOS library found zero cyclic groups. These measurements cover dependencies between top-level owners. The [system map](../almanac/architecture/system-map.md) identifies runtime state, entry points and validation for each owner. The [task pool](ARCHITECTURE_TASKS.md) explains the leading remaining token matches and the decisions needed for further migrations.

### Platform runs

| Environment | Scope | Result |
| --- | --- | --- |
| macOS arm64 | `cargo test --locked --workspace --all-targets --all-features --no-fail-fast` with four test threads, plus `cargo test --locked --workspace --all-features --doc` | 4,614 passed in the all-targets run. The harness-free RPC target succeeded. One doctest passed. Three manual benchmarks ran separately in release mode and all passed. |
| Linux x86-64 GNU | 26 compiled test binaries and the Red executable in a disposable desktop | 3,574 passed. Four checkout-dependent tests were filtered. Three manual benchmarks were ignored. Self-check passed. |
| Windows x86-64 GNU LLVM | The same 26 suites and the Windows executable in a disposable desktop | 3,389 passed. Five tests were filtered. Three manual benchmarks were ignored. Self-check passed. The final command exceeded the tool’s response timeout, and all 26 guest logs subsequently recorded successful completion. |

The guest runs used 18 library suites and eight integration suites covering movement, multi-cursor edits, package resolution, embedding, native features, the standard library and runtime conformance. The desktops received compiled artifacts and JSON data. Four tests locate external examples in the checkout. Windows also requires an OS privilege for the snapshot symlink fixture. The complete macOS run exercised these fixtures. The Windows test ABI was `x86_64-pc-windows-gnullvm`. The distribution target uses MSVC. The delayed-Git regression passed on Linux, and the focused index test also completed on Windows.

### Toolchain and behavior

- Both the workspace and root Clippy invocations passed with all targets, all features and warnings denied. Formatting, documentation with warnings denied, selected package doctests with default features disabled and the independent Husk smoke build passed.
- Red’s health check activated all 13 bundled plugins. The Git and Neo-tree Husk packages passed 13 and three tests, respectively. Workspace search matched all 75 FFF cases across three root layouts. The patched terminal library passed four Red-specific cases and the keyboard protocol passed 20.
- The CI and release scripts passed 102 Python tests. Workflow lint, the release campaign, README references and Markdown links passed. The host API check compared pending 0.23.0 against released 0.22.0 in Red v0.12.0. The snapshot schema is 2 and detach IPC is version 5. [Public API decisions](adr/0010-subsystem-dependencies.md#decisions-applied-during-migration)
- The release navigation suite passed 17 tests. The terminal benchmark sent 64 inputs in each of five scenarios and verified the final documents. The observed 95th-percentile time from key injection to statusline update ranged from 0.304 to 1.585 ms across scenarios. The Husk cursor callback measured 849 µs at the 95th percentile over 2,000 invocations and passed its assertion.
- The three manual release benchmarks exercised resize output, file-picker discovery and streaming queries. The picker fixture contained 12,002 synthetic files. Streaming discovery completed in 105 ms. These timings describe a single macOS run.

## Product decisions after verification

### Editor packaging

The maintainer confirmed that the editor runtime and public library should ship together in `red`. At `b8356950`, Cargo metadata listed 20 workspace packages. Only `red` used the editor, including both interactive and detached sessions. [ADR 0010](adr/0010-subsystem-dependencies.md#editor-packaging) records when to revisit extraction and independent versioning.

### Window ownership

The maintainer approved moving live cursor and viewport ownership into each window. At `91c2b6e7`, `sync_with_window` and `sync_to_window` copy the focused view between editor fields and the window. Implementation starts with the two-split regression described in the [task pool](ARCHITECTURE_TASKS.md#window-cursor-and-viewport). [Ownership decision](adr/0010-subsystem-dependencies.md#window-ownership)

### Husk plugin host

The maintainer approved migrating Red’s plugin host to the public Husk embedding API. At `67d1a18b`, Red stores a compatibility VM per plugin. The public instance can retain a closure returned by a script factory. Registering a command requires the host to retain a function passed as an argument, which the current native argument conversion rejects. The [first migration step](ARCHITECTURE_TASKS.md#husk-plugin-host) exercises that registration with a picker across successful and failed reloads.

### Deno plugin examples

With maintainer approval, retired eight top-level JavaScript and TypeScript examples, the three-file mock host and test harness, and the two-file TypeScript package. The package’s advertised declaration file was deleted in `9fa163b3` during the switch to Husk. Caller inspection found that the current runtime and CI use the supported Husk and RPC examples. The [examples guide](../examples/README.md#plugins) now directs JavaScript authors to the Node.js RPC plugin. Its historical link points to the parent of the runtime replacement, `cbe586ac`, verified on GitHub and in the local tree with all 13 retired paths and `types/red.d.ts`.

Independent review checked the deletion list, build and packaging references, supported RPC manifests and pinned GitHub tree. The Python and Node.js RPC examples passed all 16 tests before removal. After removal, all 63 tests in the CI policy, doctest selection, performance scripts, RPC examples and JSON workbench suites passed, including all eight Node.js RPC tests. The link checker validated 203 Markdown files.

### Closure cells in sibling blocks

At `0eb47966`, two blocks each declared `x` and returned a callback. The public engine returned `(2, 2)` after the first block had stored 1 and the second had stored 2. Renaming the second variable yielded `(1, 2)` in both native and legacy mode. The maintainer approved declaration identity in both profiles. A checked-in public engine test reproduced the failure before the change.

The lowerer assigns a fresh ID to each declaration in source order. The runtime releases ordinary cells at lexical scope exit and keeps captured cells available for subsequent evaluations of that declaration within the call. REPL collection traces a finished block’s captured cells through the surviving callbacks. The public HIR summary now counts declarations. A program that retains two separate bindings can require an additional heap cell. Under unchecked compilation, redeclaring a name with another `let` also creates a distinct binding. Assigning to the existing variable shares the update.

Independent review identified two regressions in interim implementations. Changing IDs alone caused ordinary sibling blocks to exhaust a one-cell heap. Releasing ordinary cells after a block also lost a previous loop value when a recursive initializer first captured its own binding in a later iteration. Both cases failed in targeted tests of the interim changes. The lowerer now identifies self-referential initializers while resolving captures. Their cells survive repeated evaluation of the declaration. Simple bindings reserve a cell before evaluating the initializer, so a heap error precedes any host effects in that initializer. The reviewer checked these corrections, reference receivers, errors and frame cleanup.

The public engine exercises separate and shared captures, loop reentry and a six-object heap across both profiles with type checking enabled and disabled. The embedding tests exercise one-cell sibling blocks and repeated REPL submissions with a saved closure. [Capture regression](../crates/husk/tests/native_language_features.rs) · [Heap and REPL regressions](../crates/husk/tests/embedding_api.rs) · [Value semantics](adr/0008-husk-value-semantics.md)

On macOS, the workspace all-targets, all-features run passed 4,617 tests with three manual benchmarks ignored. The doctest, strict workspace Clippy, formatting, standalone Husk build and Red self-check passed. The release cursor callback measured 1.551 ms at the 95th percentile over 2,000 calls, within its 4 ms budget.

### Native plugin policy

The maintainer approved preserving the legacy profile for existing plugins and selecting native Husk explicitly in new templates after the buffer picker passes end-to-end checks. At `ff188292`, all 13 bundled plugin entrypoints compiled with Red’s host declarations in legacy mode. Changing only the profile to native produced errors in every entrypoint, including unknown `JsValue` and mismatched return types. The [decision](adr/0010-subsystem-dependencies.md#plugin-language-profile) and [approved tasks](ARCHITECTURE_TASKS.md#native-plugin-profiles) specify the order. All six product decisions are now recorded.

### Window migration

The two-split fixture reproduced a plugin viewport at line 0 after its window had already scrolled to line 11. An independent test of synchronous Husk queries failed at a focus change between equal-sized splits. The editor now routes motion and scrolling to its focused leaf, dropping eight duplicate fields and both synchronization methods. A saved WindowView is a temporary value for background operations. The UI, plugin snapshots, detached cursor and persisted layouts use the same positions. The focused leaf takes priority for document-level fallbacks, and temporary edits seed their cursor from a visible view. Ordinary splits retain their prior initial position policy.

Inactive views of the edited document follow ordered scalar replacements, including undo and redo. One transform serves marks and view anchors. A shared rope snapshot lets untouched lines move without grapheme scans. For wholesale replacements, a bounded diff refines the changes around equal text. Height changes scroll the viewport to retain the absolute cursor row. Focus and layout actions preserve the preferred display column across short lines. The plugin cursor fast path patches window and editor metadata together and shares the viewport rows.

Independent review identified equal-geometry focus changes, preferred columns, mixed line endings, wholesale replacements, background buffer selection, large sibling lines and replay order. Targeted tests reproduced the stale viewport and the unchanged sibling after an edit. The two-split, cached plugin query, preferred-column, Unicode/CRLF and history fixtures now pass. The first complete Red run after the migration passed 4,183 tests. A later run under build load timed out in Git subprocess fixtures. All eight Git refresh fixtures passed on the same binary in isolation. [Window behavior](../almanac/architecture/editor/buffers-and-windows.md)

## Public host migration

- Red registers its public host functions from the same declarations its type checker uses. Each compiled plugin, Git helper and tree helper now runs through the public embedding facade. The dependency check rejects reintroducing a direct runtime dependency. [Ownership](adr/0005-husk-engine-ownership.md)
- One mutable editor host serves independent instances. Registrations and nested state retain closures until their final owner drops. Script snapshots isolate export and teardown. Red stages operations, rejects callable state across generations on import, and publishes the replacement after all hooks succeed.
- Independent review identified callback identity across snapshots, lifetime of nested state, parameter scope for associated functions and legacy source modules named `red`. Revised the implementation and added fixtures for root limits, snapshots, picker success and rollback, exported state and module precedence. Lower-level Rust API consumers still exercise the compiler and VM directly.
- The initial all-targets run passed 4,625 tests. A later concurrent run failed three scheduler deadline checks and an invalid module-collision fixture. After correcting the fixture, all nine module-collision and scheduler cases passed in a serial run. Final workspace validation covers the combined changes.

## Native picker

- The buffer picker is the first bundled plugin to select native in its manifest. Directory packages and single-file plugins can opt in. Unmarked Red plugins select the legacy profile. The native host declaration supplies typed parameters, optional arguments and a trailing argument list for action dispatch. Opaque fields in host data keep their dynamic shape. Historical host signatures derive from the same declarations. [Profile settings](EXTERNAL_PLUGINS.md#husk-language-profile)
- The picker fixture installs the actual source and manifest, activates through the registry and completes its request and picker callbacks after a failed reload. A successful replacement invalidates an outstanding request. The split fixture verifies UTF-8 locations. An isolated CLI session ejected, installed, listed, updated and removed the picker.
- The real stdio server accepted the picker, diagnosed a bad argument in an unsaved overlay and accepted that expression in a legacy sibling. Switching the manifest profile twice updated diagnostics on the open documents. Editing a parent manifest also switched a nested package. [Language-server behavior](HUSK_LSP.md#red-integration)
- Independent reviews identified ambiguous manifest ownership, conditional declarations checked before selection, rollback on malformed metadata, host signatures and shadowing, and settings for unrelated scripts. Changes cover these cases, forwarded defaults for configured sources and watches for parent manifests. The macOS all-targets, all-features workspace run passed 4,630 tests with three manual benchmarks ignored.

## RPC fixture publication

The document watch-cap test observed a completion file during a write and tried to deserialize empty JSON. The fixture now publishes each payload through the existing sibling-file writer. Observing the final pathname also observes the complete value. The two panel checks can use the same readiness signal as the other readers. Independent source review inspected the remaining writes and the harness-free RPC suite passed. [Fixture producer](../tests/rpc_connection.rs)

## Bundled profile migration

- Both Husk plugin templates and all 13 bundled scripts now select native explicitly. Their behavior fixtures load the manifest selected by the registry. The Git scheduler harness supplies a substitute process with the shipped profile. Each script can travel with its sibling manifest. The pending host API entry includes the language setting and opaque host payload in 0.23.0. [Author guide](EXTERNAL_PLUGINS.md#husk-language-profile)
- Five scripts worked with the new native host declarations immediately. Migration of the remaining eight made dynamic host fields explicit, added typed array boundaries and preserved wide identifiers and elapsed times. The initial storage conversion exposed an extra redraw in the breadcrumb cache. A trusted `HostValue {}` literal now constructs a shared dictionary that preserves its typed elements and callbacks. Script-defined records retain nominal identity.
- A probe found 11 native plugins failed with validation disabled. Ten were missing a resolved `Some` constructor and one a resolved method. Native compilation now infers these targets before lowering and discards unchecked diagnostics. The self-check verifies both settings with production host snapshots. Manifest discovery supports linked scripts and rejects competing directory and script declarations. Ejection carries activation rules as well as the language selection.
- Independent source reviews covered the compiler and host, editor and language server, and package and release integration. The architecture test found 67 library owners with 268 edges and 20 workspace packages with 55 edges. Both graph checks passed. The task pool records the remaining product-dependent work. [Task pool](ARCHITECTURE_TASKS.md)

### Profile verification

| Run | Result |
| --- | --- |
| macOS arm64 | 4,633 workspace tests passed with all targets and features enabled. Three manual benchmarks were ignored. The harness-free RPC target and one doctest passed. Strict workspace Clippy and formatting passed. |
| Linux x86-64 GNU | 3,592 tests passed across 26 binaries. Three benchmarks were ignored and five fixtures requiring the original checkout were filtered. Self-check passed. |
| Windows x86-64 GNU LLVM | 3,405 tests passed across 26 binaries. Three benchmarks were ignored and six tests were filtered, including the five checkout fixtures and one symlink-privilege case. Self-check passed. |
| CLI and LSP | Release self-check activated all 13 plugins in both validation modes. The picker completed eject, install, list, update and remove in an isolated config. The stdio server accepted all 13 sources, diagnosed an invalid argument in an overlay and responded to profile changes for both a script and a nested package. |
| Toolchain | The standalone Husk smoke workspace and 102 Python tests passed. The API check compared pending 0.23.0 with the released 0.22.0 in Red v0.12.0. |
| Release workloads | The cursor callback measured 1.520 ms at p95 across 2,000 iterations against its 4 ms budget. Five navigation scenarios each verified the final document and view after 64 inputs. |

The platform runs used disposable desktops and checksum-verified cross-compiled artifacts. All 26 guest result logs were inspected after the transport timed out. During concurrent builds, the macOS Git fixture exceeded its process deadline and the release cursor check measured 11.28 ms at p95. The eight scheduler tests, complete workspace and benchmark passed after the builds finished.

## Manifest read compatibility

A 1,048,916-byte installable manifest exposed the indexing limit leaking into the package loader. The CLI rejected it at `6750a13b`. The loader now uses its historical reader for package installation, activation, reload and ejection. The language server supplies its bounded reader to the same manifest discovery operation. Independent review checked both paths. Installation of a manifest larger than 1 MiB succeeded on macOS, Linux and Windows.

The final macOS workspace run passed 4,633 tests with three benchmarks ignored. Strict Clippy, formatting, the isolated picker CLI workflow, all 13 profiles through stdio and the link check passed. Rebuilt all 26 guest suites for each platform. Re-ran the Red library, movement and multi-cursor suites with the new binaries, totaling 3,188 passes on Linux and 3,013 on Windows. The other 23 binaries matched their tested versions by SHA-256. Combined coverage and exclusions therefore match the [platform totals](#profile-verification). Both validation modes passed the final guest self-checks.

## Integration with the Lua SDK

The branch now builds on `80596d14`, which supplies Lua implementations of all
13 bundled plugins and the Lua authoring SDK. External Husk plugins select
native semantics through a manifest. The historical results above describe
the original governance branch before this migration. Its original tip is
available at `6113faad`. [Current ownership](adr/0010-subsystem-dependencies.md#plugin-language-profile)

- The registry observes a script, its manifest, and its imported sources in one
  set per load attempt. A missing required Lua module can be created to revive
  a failed load. A malformed edit preserves live handlers. Source tracking
  resumes when the manifest is repaired.
- Both engines stage their effects through the same host. The shared dialog
  path accepts Lua registrations and retained Husk functions. Git and NeoTree
  serve older Husk helper calls through the bundled Lua implementation.
- NeoTree tracks the current search request ID so an older response to the
  same query cannot replace a newer result. The regression delivers the
  responses out of order.
- The installer and language server exercise the [native Husk picker](../examples/husk-plugin/buffers.hk).
  The fixture installs a script and sibling manifest, opens a picker, rejects
  two malformed replacements, selects a buffer through the old callback and
  invalidates pending requests after a successful replacement.
- The SDK generator and static validator read the shared host schema. The
  authoring worker receives its fixture driver from the editor. This keeps
  the runtime and language services independent of the editor implementation.

### Verification after the rebase

The 82 commits have corresponding entries in the new history. The comparison
with `git range-diff --creation-factor=95` paired 60 identical patches and 22
adaptations. The former bundled Husk migration now supplies native dictionary
literals and unchecked lowering for external packages. The hidden `__worker`
subcommand is dispatched by the editor CLI. Rust callers constructing that
internal command use `cli::PluginCommand::Worker`.

| Check on macOS arm64 | Result |
| --- | --- |
| Workspace tests | 4,648 passed with all features and targets. Three manual benchmarks were ignored. The harness-free RPC suite and one doctest passed. |
| Architecture | The library graph has 67 owners and 271 edges. The workspace has 20 packages and 55 edges. The dependency checks passed. The graph introduction and window migration commits also passed a workspace build check. |
| Actual editor | Four isolated terminal sessions opened two files and switched buffers using the picker. The status dialog showed all 13 defaults active with Lua, all 13 native Husk overrides from `6113faad` active, and all 13 legacy Husk overrides from `8a53255d` active. The runtime inventory confirmed the user files won resolution. Installing the native example alongside Lua yielded 14 active plugins and a working `:HuskBuffers`. |
| Language servers | LuaLS 3.19.2 completed buffer methods, inferred the selection, and diagnosed invalid method and argument types. The embedded Husk server checked the external picker, a legacy sibling and profile changes on unsaved overlays and nested packages. |
| Release benchmark | The Lua indent guides callback measured 0.332 ms at p95 over 2,000 calls against the 4 ms budget. |
| Other checks | Strict workspace Clippy, formatting, standalone Husk, Red self-check, 102 Python tests and the API check against v0.12.0 passed. The link checker validated 207 Markdown files. |

The first test pass exposed a release fixture referencing the retired Husk
entrypoint. The release fixture now loads the Lua package. Two Git scheduler
cases exceeded their deadlines during concurrent builds. All eight scheduler
tests passed alone and the complete suite passed on the final tree. The LuaLS
completion check timed out in the first temporary workspace and passed when
repeated with the generated project under `/private/tmp`. The Linux and Windows
runs earlier in this log cover the original branch through `6113faad`.
