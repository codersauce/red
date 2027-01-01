# Changelog

All notable changes to Red are documented in this file.

## [0.18.2](https://github.com/codersauce/red/compare/v0.18.1...v0.18.2)

### Bug Fixes

- **agent:** Read a command as the shell in the user's terminal does ([1ff3929](https://github.com/codersauce/red/commit/1ff39296c868b66b2967579287959f805f5e0d9a))
- Use lists such as .gitignore only from local places ([bef99fb](https://github.com/codersauce/red/commit/bef99fb04e9c8b4c7e4a9db88554fc8fbb169928))
- Find the repository of a folder in the same place as Git does ([#680](https://github.com/codersauce/red/issues/680)) ([447adc0](https://github.com/codersauce/red/commit/447adc0b9e2dfa6151a84da6b75b49290d1ade96))
- **editor:** Bring marks and the last selection back with undo ([#678](https://github.com/codersauce/red/issues/678)) ([bee28fa](https://github.com/codersauce/red/commit/bee28fa84cb829c62188edecf53b84f1dfd5fc93))
- **editor:** Keep typing in the right line when a file changes on disk ([#677](https://github.com/codersauce/red/issues/677)) ([78b2d06](https://github.com/codersauce/red/commit/78b2d0609a334fed115bd74ab455ce1b59acc564))
- End when the terminal has closed, and don't wait for folders that don't answer ([#675](https://github.com/codersauce/red/issues/675)) ([7d8df10](https://github.com/codersauce/red/commit/7d8df10806d157cd557f8c490cb52fd0411ffccb))
- Start a program that was just written even if Linux calls it busy ([#674](https://github.com/codersauce/red/issues/674)) ([a02ebcf](https://github.com/codersauce/red/commit/a02ebcf75d4f04137fd34174136cd32b2204edd4))
- **editor:** Keep reverts, snippets, ctrl-u, and dot right after compound edits ([#673](https://github.com/codersauce/red/issues/673)) ([15fc42b](https://github.com/codersauce/red/commit/15fc42b28fcf6ef6d6fefdaf9466562a03391c6e))
- **editor:** Undo what was just typed in insert mode, and recover text with broken undo steps ([#669](https://github.com/codersauce/red/issues/669)) ([d6169a5](https://github.com/codersauce/red/commit/d6169a5a6db6f4ba6f09ad42014b63d5713d908e))
- **deps:** Update zbus and zvariant for RUSTSEC-2026-0740 and RUSTSEC-2026-0741 ([#667](https://github.com/codersauce/red/issues/667)) ([da97f51](https://github.com/codersauce/red/commit/da97f517f6547b8b908592db179d1b0ad077fe0b))

### Testing

- **agent:** Compare with the Bash that is installed ([fcd97b0](https://github.com/codersauce/red/commit/fcd97b02108ce8059ff18d3fc9d5c84ab2b789cf))

## [0.18.1](https://github.com/codersauce/red/compare/v0.18.0...v0.18.1)

### Features

- **claude:** Follow the user's Bash permission rules in Red's terminals ([#650](https://github.com/codersauce/red/issues/650)) ([8983d24](https://github.com/codersauce/red/commit/8983d2414e6bc8ac0d1d0f7fef62be8e50bcb2cc))

### Bug Fixes

- **detach:** Keep a session running if red --stop can't save its unsaved text ([#662](https://github.com/codersauce/red/issues/662)) ([69f0af6](https://github.com/codersauce/red/commit/69f0af6e4ef4e675d7e064947e2a3c3c5099c012))
- **claude:** Compare command names with the bash rules in any letter case ([#661](https://github.com/codersauce/red/issues/661)) ([ac77eb8](https://github.com/codersauce/red/commit/ac77eb88194c81a04ab82520037f7ab8b77f9798))
- **claude:** Limit how long red checks deeply nested commands ([#660](https://github.com/codersauce/red/issues/660)) ([80fc24c](https://github.com/codersauce/red/commit/80fc24c2ad3352b706c10b6741b67a1f36f2a5b0))
- **deps:** Update zbus to 5.19.1 for RUSTSEC-2026-0724 ([#656](https://github.com/codersauce/red/issues/656)) ([fefc084](https://github.com/codersauce/red/commit/fefc084fe4caae5db8b18c2d8aed6a40d861f0e7))
- **revide:** Start on Linux systems with glibc 2.34 or newer ([#657](https://github.com/codersauce/red/issues/657)) ([00ed410](https://github.com/codersauce/red/commit/00ed41099b0495c3977c1ebfd8eba8ed50b9a9b6))
- **session:** Keep scratchpads that a resumed editor never had open ([#655](https://github.com/codersauce/red/issues/655)) ([2432fab](https://github.com/codersauce/red/commit/2432fabb9d6a38dec8ec558e1e0f09196db1a82a))
- **terminal:** Keep the user's own keys in terminals that are not shared ([#654](https://github.com/codersauce/red/issues/654)) ([e03a709](https://github.com/codersauce/red/commit/e03a7092d14bfb3865843f514a4c1a5b12b72020))
- **terminal:** Withdraw a waiting share with ctrl-w enter, keep a program's last output, and close two bash rule gaps ([#653](https://github.com/codersauce/red/issues/653)) ([d9c5bcd](https://github.com/codersauce/red/commit/d9c5bcd409c7e29351e7b5042f5e6126c4b3ffc6))
- **detach:** Make red --stop wait for the end and leave attached terminals without an error ([#652](https://github.com/codersauce/red/issues/652)) ([64f6b64](https://github.com/codersauce/red/commit/64f6b643beb0ef423bbf44e4cfb39c791aa850ec))
- **detach:** Exit successfully when an attached client quits ([#637](https://github.com/codersauce/red/issues/637)) ([6979b17](https://github.com/codersauce/red/commit/6979b17590b8cda3224feb76fa59e025d15d959e))
- **agent:** Share a terminal only when the message that names it is sent ([#651](https://github.com/codersauce/red/issues/651)) ([b8c1e59](https://github.com/codersauce/red/commit/b8c1e59f8142ba9662be7d0a91c83c1d22977d48))
- **editor:** Free a stuck folder listing and say why there is no definition ([#649](https://github.com/codersauce/red/issues/649)) ([9adf71f](https://github.com/codersauce/red/commit/9adf71fff32d2f9d976986e61aada63e07874b61))
- **session:** Point out unsaved text after a crash and bring all of it back ([#648](https://github.com/codersauce/red/issues/648)) ([bf8d02c](https://github.com/codersauce/red/commit/bf8d02c2011b8c3fc6fc1c5e6189e35cf101e989))
- **packaging:** Update Scoop and Arch packages to v0.18.0 ([#647](https://github.com/codersauce/red/issues/647)) ([c9de53d](https://github.com/codersauce/red/commit/c9de53dd12874627efa74a7cf5785951472c6a8e))

### Testing

- Keep stand-in programs from failing with "Text file busy" ([#658](https://github.com/codersauce/red/issues/658)) ([b4459e2](https://github.com/codersauce/red/commit/b4459e2061c252c69d00ce72237dd7a0e9d3fbb6))

### Continuous Integration

- **release:** Allow a manual release build on WarpBuild Macs ([#646](https://github.com/codersauce/red/issues/646)) ([bbf7648](https://github.com/codersauce/red/commit/bbf764858fd75b104db7baa2c18beae93aea9857))

## [0.18.0](https://github.com/codersauce/red/compare/v0.17.0...v0.18.0)

### Features

- **blood:** Let the first Blood file bleed once ([#636](https://github.com/codersauce/red/issues/636)) ([519f915](https://github.com/codersauce/red/commit/519f91520134cbcc56240e1d0cb91b489b089a72))
- **blood:** Add a setting for a calmer blood mode ([#635](https://github.com/codersauce/red/issues/635)) ([2e5f74f](https://github.com/codersauce/red/commit/2e5f74f36a5e1161a93bf6cb769e005d73d098a9))
- **revide:** Paint blood mode as a liquid ([#633](https://github.com/codersauce/red/issues/633)) ([5ab34c5](https://github.com/codersauce/red/commit/5ab34c53fd93ae2f869ca7eae6f69b52f09ef4eb))
- Let deleted text, errors and saves bleed in blood mode ([#630](https://github.com/codersauce/red/issues/630)) ([21177f2](https://github.com/codersauce/red/commit/21177f2ad544f816bdbbf2622f9c56ff0402475b))
- **editor:** Spill blood over the page with :blood ([#619](https://github.com/codersauce/red/issues/619)) ([98d2961](https://github.com/codersauce/red/commit/98d2961a6effa152cc6ae890889dbe4b64303f00))
- **revide:** Add blood, portal, tesla, silk, wake and shatter cursor effects ([#620](https://github.com/codersauce/red/issues/620)) ([5c9ac41](https://github.com/codersauce/red/commit/5c9ac417c369a351ddfd97dae8ba380cbce30f39))
- **guide:** Give Flare better models and a second try ([#618](https://github.com/codersauce/red/issues/618)) ([e139aa0](https://github.com/codersauce/red/commit/e139aa0c26e7945ad1bd4738014b94cb6125491a))
- **guide:** Talk to the editor with Flare ([#599](https://github.com/codersauce/red/issues/599)) ([4c391cf](https://github.com/codersauce/red/commit/4c391cf558ed862b0ac9ca6bf0ee135ad5e84dc6))
- **images:** Ask Windows terminals too, and keep keys typed while Red starts ([#600](https://github.com/codersauce/red/issues/600)) ([cbe42ff](https://github.com/codersauce/red/commit/cbe42ff7fb142027acd495b00e0ebf4d1b0660e0))
- **agent:** Show pictures in the conversation ([#592](https://github.com/codersauce/red/issues/592)) ([627a57d](https://github.com/codersauce/red/commit/627a57d870f458e721a8acffc8839b2b9f3cbf4c))
- **editor:** Support vim's ctrl-w, ctrl-u, ctrl-r, and ctrl-c in insert mode ([#591](https://github.com/codersauce/red/issues/591)) ([e377d27](https://github.com/codersauce/red/commit/e377d27e2185ad91443a099c45ab6e2e5c562bc5))
- **agent:** Run and watch the agent's commands in Red's own terminals ([#587](https://github.com/codersauce/red/issues/587)) ([9ca8e4c](https://github.com/codersauce/red/commit/9ca8e4c1d0ca92ab06a2cd7ddc14d1c74d44c159))
- **agent:** Paste images into a message ([#586](https://github.com/codersauce/red/issues/586)) ([fde925b](https://github.com/codersauce/red/commit/fde925bf431f2952931f4f139a69c9ae3fc07a67))
- **markdown:** Draw more Mermaid diagrams, also in the agent's conversation ([#585](https://github.com/codersauce/red/issues/585)) ([1c0e872](https://github.com/codersauce/red/commit/1c0e87252fcf6f4d5db6d2331d214da9b1dfd024))
- **lsp:** Restart stuck language servers with :LspRestart ([#580](https://github.com/codersauce/red/issues/580)) ([17a2279](https://github.com/codersauce/red/commit/17a2279de034b843f0b2b6d6def80bd02c028945))
- **agent:** Pin the question above its answer and jump to either end ([#579](https://github.com/codersauce/red/issues/579)) ([c1c2a79](https://github.com/codersauce/red/commit/c1c2a7954305d402b628bc0e4628772e1a1f3652))
- **agent:** Confirm copies in the agent window and copy on select ([#578](https://github.com/codersauce/red/issues/578)) ([b8d11d2](https://github.com/codersauce/red/commit/b8d11d27f76b15bf9477843f8f9a5b08bd7a41ce))
- **syntax:** Highlight tmux configuration files ([#567](https://github.com/codersauce/red/issues/567)) ([80d78e1](https://github.com/codersauce/red/commit/80d78e105c2412f0e28e207764455e62c98f24f0))

### Bug Fixes

- **agent:** Share only the terminals that the user names ([#643](https://github.com/codersauce/red/issues/643)) ([56f619e](https://github.com/codersauce/red/commit/56f619ef7035ffe79d27f11dfa27263d30d60934))
- **editor:** Keep the text of a deleted file that is still open ([#642](https://github.com/codersauce/red/issues/642)) ([7d8321b](https://github.com/codersauce/red/commit/7d8321b763e06a82b591b3d0c7156a776cdcd203))
- **editor:** Stop `.` from ending red after `J` on a selection ([#639](https://github.com/codersauce/red/issues/639)) ([bbf2257](https://github.com/codersauce/red/commit/bbf225723656977225df55a839172a63b1d73386))
- **guide:** Stop freezing when Flare no longer needs a search ([#640](https://github.com/codersauce/red/issues/640)) ([70695f2](https://github.com/codersauce/red/commit/70695f2d36e39a22038e12be948954d0af669637))
- **editor:** Stop crashing after joining selected lines ([#638](https://github.com/codersauce/red/issues/638)) ([23ff716](https://github.com/codersauce/red/commit/23ff7163f3ab2983dc2b9c0234ee593da614a219))
- **terminal:** Say that Claude Code's rules do not apply in a terminal you hand over ([#634](https://github.com/codersauce/red/issues/634)) ([57c9d64](https://github.com/codersauce/red/commit/57c9d644febb8e9e634a41fa06b5e1dba233b022))
- Keep the pane title in tmux and say what Flare needs without Codex ([#632](https://github.com/codersauce/red/issues/632)) ([f55a71a](https://github.com/codersauce/red/commit/f55a71a0a38aac0a6867c254749608f4a0b48c92))
- **terminal:** Refuse a line as soon as a Codex rule forbids one of its commands ([#631](https://github.com/codersauce/red/issues/631)) ([73ff178](https://github.com/codersauce/red/commit/73ff1788ac536d6b8b6b9796619e2a79f9cfce7c))
- Start on Linux with glibc 2.34 ([#629](https://github.com/codersauce/red/issues/629)) ([5c2cefd](https://github.com/codersauce/red/commit/5c2cefd65aa4a121243c1ae68235bfce5cb68cec))
- Keep Git status on Windows in the project's own checkouts ([#626](https://github.com/codersauce/red/issues/626)) ([7a61be7](https://github.com/codersauce/red/commit/7a61be724073d8cda7b38c54232544797c207369))
- **helix:** Don't count compiling a query against its time limit ([#627](https://github.com/codersauce/red/issues/627)) ([4dc3eb8](https://github.com/codersauce/red/commit/4dc3eb85433bddf1e08f067391d9217bc839461a))
- **lsp:** Show rust methods after a dot instead of timing out ([#623](https://github.com/codersauce/red/issues/623)) ([881ac19](https://github.com/codersauce/red/commit/881ac1915ccca24c3d02033f17e9506962513d3b))
- **agent:** Let Claude Code work in the worktrees of a trusted repository ([#622](https://github.com/codersauce/red/issues/622)) ([1fee481](https://github.com/codersauce/red/commit/1fee481a7a87a893dd8fe9709cd6abfcdbcf49bf))
- Pick files and repositories only on this computer or on the project's own share ([#617](https://github.com/codersauce/red/issues/617)) ([61a8e0b](https://github.com/codersauce/red/commit/61a8e0b5108a30ae9fd3c14fa4b2c0a3cb29c937))
- **editor:** Let escape cancel a count, as in neovim ([#621](https://github.com/codersauce/red/issues/621)) ([0021e85](https://github.com/codersauce/red/commit/0021e85f35f360334fed5e4f713ae0b8260dd7a5))
- **lsp:** Limit the memory of a stuck language server and end its processes ([#612](https://github.com/codersauce/red/issues/612)) ([8afb7a3](https://github.com/codersauce/red/commit/8afb7a307b29a633782d17abb68a08834c92ac5b))
- **editor:** Keep the cursor visible when jumping within a long wrapped line ([#616](https://github.com/codersauce/red/issues/616)) ([119a2d7](https://github.com/codersauce/red/commit/119a2d73e5fb648f51fb914213ff77eeecd8c841))
- **plugins:** Remove RPC storage on plugin remove --purge ([#574](https://github.com/codersauce/red/issues/574)) ([e38fde0](https://github.com/codersauce/red/commit/e38fde0e1a8e30ff0fd9b79d3d4b6ab963964cdd))
- **plugin:** End a stuck plugin worker when red is gone ([#614](https://github.com/codersauce/red/issues/614)) ([a9907bf](https://github.com/codersauce/red/commit/a9907bfcd9b1d452277cb27c96cf34a3d7587c21))
- **lsp:** Start when the language server can't open the first file ([#613](https://github.com/codersauce/red/issues/613)) ([fc366be](https://github.com/codersauce/red/commit/fc366be341438a9358c30979dbf661d84e697c53))
- **window:** Keep the cursor when splitting a window ([#611](https://github.com/codersauce/red/issues/611)) ([c5a0879](https://github.com/codersauce/red/commit/c5a0879daf22e4b3c18f811da40ad7f29aa85f8a))
- **editor:** Give put text the line ending of the file ([#609](https://github.com/codersauce/red/issues/609)) ([4f83339](https://github.com/codersauce/red/commit/4f83339081b69719cd04a04c08087f55ff052ca1))
- **editor:** Keep CRLF line endings when pasting several lines in insert mode ([#606](https://github.com/codersauce/red/issues/606)) ([014e281](https://github.com/codersauce/red/commit/014e2811c7591f2aff7329597d815b2707f27fe0))
- **release:** Start on Linux systems with glibc 2.34 again ([#607](https://github.com/codersauce/red/issues/607)) ([8fefca0](https://github.com/codersauce/red/commit/8fefca0ba13e269dbb4810fbd9eec868d71c5441))
- **images:** Draw images at their place in tmux ([#604](https://github.com/codersauce/red/issues/604)) ([b711d80](https://github.com/codersauce/red/commit/b711d802efb6a3e1a1cafbc4f56e4e5e41650cc1))
- **editor:** Keep arrow keys and ctrl-u right after suggestions and inserted registers ([#601](https://github.com/codersauce/red/issues/601)) ([b6baa4b](https://github.com/codersauce/red/commit/b6baa4b75f53fa90947f4a7a1bdc30d4e329d118))
- **terminal:** Keep the last words when the window closes ([#605](https://github.com/codersauce/red/issues/605)) ([bd3d08c](https://github.com/codersauce/red/commit/bd3d08cbdb534518a7929529c7fab55605a23f73))
- **terminal:** Keep the agent's commands off the clipboard in shared terminals ([#603](https://github.com/codersauce/red/issues/603)) ([79fee14](https://github.com/codersauce/red/commit/79fee143bc9ee989740c844b3e741c866fac4965))
- **terminal:** Keep a paste together that arrives while Red starts on Windows ([#602](https://github.com/codersauce/red/issues/602)) ([0b7d950](https://github.com/codersauce/red/commit/0b7d9509be82d1adb283eecd63e6e8d2013568b5))
- **release:** Ship every license and check that terminals work ([#598](https://github.com/codersauce/red/issues/598)) ([f8220ee](https://github.com/codersauce/red/commit/f8220eea579a8efeb16aa762d5f5d7a523763a9d))
- **editor:** Keep running when Escape follows an arrow key in a new indented line ([#597](https://github.com/codersauce/red/issues/597)) ([a841853](https://github.com/codersauce/red/commit/a84185303649cf6cde4c5dec94bf90ee68fa2f4e))
- **editor:** Keep the cursor visible next to comments and search less for Copilot ([#596](https://github.com/codersauce/red/issues/596)) ([95317fb](https://github.com/codersauce/red/commit/95317fb300f346bed2adc17afe4ff5db4e7d711a))
- **images:** Draw Sixel images in their own proportions ([#595](https://github.com/codersauce/red/issues/595)) ([49ded77](https://github.com/codersauce/red/commit/49ded77d3ea3de160268c300d85e220433a27ab2))
- **terminal:** End after a signal even if the terminal takes no more output ([#593](https://github.com/codersauce/red/issues/593)) ([dcd769f](https://github.com/codersauce/red/commit/dcd769fe7a6eddd02cc2199d635b2ba0c165142b))
- **terminal:** Keep what is typed while Red starts ([#590](https://github.com/codersauce/red/issues/590)) ([8af4e5f](https://github.com/codersauce/red/commit/8af4e5f5ba4a0b3bd3f61d6640c9f4c586187124))
- **editor:** Fix pickers, settings, and recovery that quietly did nothing or too much ([#589](https://github.com/codersauce/red/issues/589)) ([9521de7](https://github.com/codersauce/red/commit/9521de7c8717e276a913bce4ffe52a7c90d45b67))
- **editor:** Keep running and keep work through bad paths, pipes, damaged plugins, and signals ([#588](https://github.com/codersauce/red/issues/588)) ([3e11bc8](https://github.com/codersauce/red/commit/3e11bc81d3edc71fd032cec593fda2d4353d53f0))
- **images:** Keep pictures right across splits, scrolling, and zoom ([#584](https://github.com/codersauce/red/issues/584)) ([8a688f7](https://github.com/codersauce/red/commit/8a688f7114b13101aee8d43e65667046c173965b))
- **agent:** Let a rebound jump key win over the Follow keys ([#581](https://github.com/codersauce/red/issues/581)) ([bf2af3f](https://github.com/codersauce/red/commit/bf2af3f6a6496a1d5719cde7f6f17570c9f8a5b7))
- **detach:** Keep the unsaved text of a crashed session when it is started again ([#577](https://github.com/codersauce/red/issues/577)) ([18949dd](https://github.com/codersauce/red/commit/18949dd0c8cad3f9a7446848d6e64d8ddc539300))
- **editor:** Survive background panics, reattach at once, and end language servers ([#576](https://github.com/codersauce/red/issues/576)) ([2a3dcea](https://github.com/codersauce/red/commit/2a3dceae668b8d6273d1b76b5ac1111f76fb84d7))
- **editor:** Prevent crashes on damaged images and split flags, and keep unsaved files open ([#575](https://github.com/codersauce/red/issues/575)) ([ee5bda7](https://github.com/codersauce/red/commit/ee5bda74f80426cba47ed888e749e0e5b62fd7ff))
- **editor:** Support Vim registers and keep edits where the cursor is drawn ([#573](https://github.com/codersauce/red/issues/573)) ([0479d2d](https://github.com/codersauce/red/commit/0479d2da87d19033b1a8225046432ae74315c951))
- **editor:** Keep picker filters, block highlights and line ends out of the wrong edits ([#572](https://github.com/codersauce/red/issues/572)) ([3d23e0d](https://github.com/codersauce/red/commit/3d23e0d852a6859823ead110951f084b4c7bf5bf))
- **config:** Start when a key group contains a mistake ([397b1b8](https://github.com/codersauce/red/commit/397b1b80705d3741bb5d47e595343f10e0e3ce68))
- **helix:** Keep the text intact when reloading a changed file ([4821cc3](https://github.com/codersauce/red/commit/4821cc3815ceb0c90f2b60d29d51f5a34f547bad))
- **agent:** Keep added lines in order when applying an edit ([7bb682f](https://github.com/codersauce/red/commit/7bb682f0bac59ed08b976d148e8fb898ff5b02b4))
- **agent:** Ask before an edit overwrites unsaved changes ([4d057be](https://github.com/codersauce/red/commit/4d057bef7ff7d52b6dea4b61812d49ebbb5c7ea5))
- **editing:** Update vimlet to 0.2.2 ([#570](https://github.com/codersauce/red/issues/570)) ([df7fd7f](https://github.com/codersauce/red/commit/df7fd7f5f231f121f68b1f6078eefc00ed416781))
- **session:** Delete old session folders on Windows too ([7cf1dd6](https://github.com/codersauce/red/commit/7cf1dd69124ad707a875560f1ed6be51a1471405))
- **session:** Delete old session folders ([c8da97b](https://github.com/codersauce/red/commit/c8da97b04c82c22905ef34a620ccfed5d06e6033))
- **files:** Undo a deletion when another trash record is damaged ([1415615](https://github.com/codersauce/red/commit/1415615da5e92622db75a8be59fbebad6d2d56db))
- **editing:** End lines only at a line feed ([a06cd98](https://github.com/codersauce/red/commit/a06cd98b07feb1c959faaba9c3b5b04eefce1fcd))
- **input:** Read keys on macOS when stdin isn't the terminal ([8ac6bdf](https://github.com/codersauce/red/commit/8ac6bdf6f752da78bf048d29fee1ae1d974c2cc6))
- **editing:** Paste a line copied from the end of a file whole ([47b768e](https://github.com/codersauce/red/commit/47b768e65414ce01730290743e9118e31564f481))
- **theme:** Report a color with other letters as invalid ([5648a32](https://github.com/codersauce/red/commit/5648a32df1d09a18711251cc600ce0678e67db80))
- **statusline:** Count Git changes in the background ([91fea22](https://github.com/codersauce/red/commit/91fea2248b72d3854c3c9bc10f3d4b8903eee03f))
- **panels:** Select the clicked row above a list of shortcuts ([86f9625](https://github.com/codersauce/red/commit/86f962578840a8fbe39bdac91689926b0c787e54))
- **markdown:** Don't download images that are turned off ([3dc6244](https://github.com/codersauce/red/commit/3dc6244c188d263b085bf0c5a6185051c76ba02c))
- **lsp:** Accept servers that describe a feature with an object ([b0191bb](https://github.com/codersauce/red/commit/b0191bbaf8df1ef7b55483b0acba9e179f73e12d))
- **filetypes:** Recognize .rpmnew files and XHTML without an extension ([6f9f088](https://github.com/codersauce/red/commit/6f9f088c6dcd6904232bced807c3a80d410f053d))
- **lsp:** Keep jumps working after go to definition without a server ([89f7500](https://github.com/codersauce/red/commit/89f7500675ded9a9ff231feef7d5f682ff5e87e2))
- **plugins:** Stop a text pattern that takes too long ([2805ba8](https://github.com/codersauce/red/commit/2805ba88ba08e13da907a834017df87c4af4b4af))
- **plugins:** Stop a plugin's companion that no longer answers ([03064d0](https://github.com/codersauce/red/commit/03064d0e2cbacf6da2af86db619b5db9a715dd57))
- **plugins:** Keep the editor open when plugin data can't be saved ([6576451](https://github.com/codersauce/red/commit/6576451bbd4254412bbec3773871f16491b16229))
- **preferences:** Keep what other windows have saved ([5f3015d](https://github.com/codersauce/red/commit/5f3015d7fb0363157d12e50ea4b185be9b842dca))
- **preferences:** Keep the old file until the new one is complete ([dc86bd3](https://github.com/codersauce/red/commit/dc86bd3d92f604f80f5814435f1336829c70c2e5))
- **save:** Finish a save when its language server is reloaded ([a44e936](https://github.com/codersauce/red/commit/a44e9369945143d8de780c63d14b0c28408ada2e))
- **lsp:** Keep the editor running when a language server stops reading ([8e23301](https://github.com/codersauce/red/commit/8e2330177d57ab9d1583f6deaf1b92dc5e4832ba))
- **editing:** Keep the cursor on pasted lines that get reindented ([#569](https://github.com/codersauce/red/issues/569)) ([663159a](https://github.com/codersauce/red/commit/663159a30a989f032296070b73777dd1892f2a2c))

### Documentation

- **readme:** Show what makes red special and use the current logo ([#615](https://github.com/codersauce/red/issues/615)) ([851fa75](https://github.com/codersauce/red/commit/851fa7505717b3f013fad83c7952996ebab00cf6))

### Refactoring

- Move shared helpers out of the Husk crates ([#563](https://github.com/codersauce/red/issues/563)) ([d278683](https://github.com/codersauce/red/commit/d27868333fec6f54715fdff9ec15329a378b604f))

### Testing

- **terminal:** Wait for a new prompt, not an earlier one ([#628](https://github.com/codersauce/red/issues/628)) ([a7c22ae](https://github.com/codersauce/red/commit/a7c22aee3b3ac3e81b35e1c41d505b8f47e0aa76))
- **git:** Give Git time to answer on a busy computer ([#625](https://github.com/codersauce/red/issues/625)) ([ade8aea](https://github.com/codersauce/red/commit/ade8aea4a5795a7b9b4381c095f9305e54b77aba))
- **images:** Wait for the picture before the reuse check ([#624](https://github.com/codersauce/red/issues/624)) ([566d90c](https://github.com/codersauce/red/commit/566d90c94a451ccd797f6c121d82a013b9d4cd84))
- Hold slow work instead of limiting its time ([#610](https://github.com/codersauce/red/issues/610)) ([3578af6](https://github.com/codersauce/red/commit/3578af636056824ff5521eca7e73c99938f57deb))
- **explore:** Prove that input works during an index without a time limit ([#608](https://github.com/codersauce/red/issues/608)) ([c2b5feb](https://github.com/codersauce/red/commit/c2b5feb05698905b442523b1010303bcf8f1d73f))
- **session:** Close the folder before it gets deleted ([87fb458](https://github.com/codersauce/red/commit/87fb458b35176dcb2aee5662f390b9be020751f6))
- **plugins:** Cover the plugin host with Lua instead of Husk ([#564](https://github.com/codersauce/red/issues/564)) ([f687c1c](https://github.com/codersauce/red/commit/f687c1c56f2688a035da9507ff0336dfc64fdd77))

### Continuous Integration

- Defer Windows validation and trim routine owner PR checks ([#644](https://github.com/codersauce/red/issues/644)) ([c9adbf5](https://github.com/codersauce/red/commit/c9adbf5aa749e411cfc39934a543b0870a10a716))
- Run slow Linux jobs on WarpBuild and scheduled tests on GitHub ([#583](https://github.com/codersauce/red/issues/583)) ([2b8b2d8](https://github.com/codersauce/red/commit/2b8b2d85d955df406b21df2626d3f3b09dedfe12))
- Run Apple Silicon jobs on WarpBuild for listed authors ([#582](https://github.com/codersauce/red/issues/582)) ([77c5260](https://github.com/codersauce/red/commit/77c52609bea0b78282ca0fc8197e62f7a19ddcd1))

## [0.17.0](https://github.com/codersauce/red/compare/v0.16.3...v0.17.0)

### Features

- **languages:** Bundle Blood support in Red ([#561](https://github.com/codersauce/red/issues/561)) ([a53a236](https://github.com/codersauce/red/commit/a53a2362ee95df389c0da6e283aa4a98e0d4a276))
- **commands:** Add :help and :h with topic search ([#560](https://github.com/codersauce/red/issues/560)) ([c4e2a0e](https://github.com/codersauce/red/commit/c4e2a0e34cb65184f15ec1e6a2604261d5acf054))
- **plugins:** Ask before approving native code from outside the catalog ([#558](https://github.com/codersauce/red/issues/558)) ([ec516f8](https://github.com/codersauce/red/commit/ec516f8d5b57db916f0bbb2ecfc8f4183009ff87))
- **plugins:** Color destructive confirmations red ([#559](https://github.com/codersauce/red/issues/559)) ([0edd55d](https://github.com/codersauce/red/commit/0edd55db05197d7b13e4c62eeaa543542983d908))
- **languages:** Set up language servers and formatters from packs ([#537](https://github.com/codersauce/red/issues/537)) ([9aeaae7](https://github.com/codersauce/red/commit/9aeaae7ec56f4afdb9bc85aa72d62e83cf48cf95))
- **ui:** Keep Enter and Esc visible in every footer ([#545](https://github.com/codersauce/red/issues/545)) ([cae2e65](https://github.com/codersauce/red/commit/cae2e65027e1fb7e71ba353e0f7fd89b9a56979f))
- **ui:** Use the same mouse and paging keys everywhere ([#544](https://github.com/codersauce/red/issues/544)) ([684227a](https://github.com/codersauce/red/commit/684227aeb172baca71466f758228265fd5418b03))
- **ui:** Share one selected row across lists ([#543](https://github.com/codersauce/red/issues/543)) ([a5b8e0e](https://github.com/codersauce/red/commit/a5b8e0e3b65d9cfe779f39b90395bdb8f9d565ff))
- **ui:** Give success, warning, error, and info one color source ([#542](https://github.com/codersauce/red/issues/542)) ([493ceeb](https://github.com/codersauce/red/commit/493ceeb934c571d83646427db44b6cf36a199b74))
- **ui:** Draw every dialog and popup with one frame ([#541](https://github.com/codersauce/red/issues/541)) ([8b08167](https://github.com/codersauce/red/commit/8b0816721cffaf850add4a35c2cb1cfcc58c8eae))
- **git:** Use native dialogs for prompts and confirmations ([#540](https://github.com/codersauce/red/issues/540)) ([3790148](https://github.com/codersauce/red/commit/379014885cc7a8441d70a32a903dade30eb7a297))
- **release:** Offer Woodblock DMGs alongside Revide Mac ZIPs ([#532](https://github.com/codersauce/red/issues/532)) ([705bf1b](https://github.com/codersauce/red/commit/705bf1bd203f49d99aeedd9468bad19a1ffa54bd))
- **revide:** Offer unsynchronized presentation for one launch ([06af8ac](https://github.com/codersauce/red/commit/06af8ac7f60cf22931fb96d1f5314910f86d79e4))

### Bug Fixes

- **onboarding:** Keep a config created during the welcome prompt ([#556](https://github.com/codersauce/red/issues/556)) ([ac987c6](https://github.com/codersauce/red/commit/ac987c64690a56cfbc8cb6ad188c40844eb53a3a))
- **session:** Keep a second editor out of a running session ([#555](https://github.com/codersauce/red/issues/555)) ([66d2f84](https://github.com/codersauce/red/commit/66d2f84fa1f966062665cd1c8199ed9726539699))
- **agent:** Reject agent edits whose range holds different text ([#478](https://github.com/codersauce/red/issues/478)) ([8d4f5bb](https://github.com/codersauce/red/commit/8d4f5bb0a05c16494cd1f8001247fc011853cbb8))
- **neotree:** Keep the plugin running when opening key help ([#539](https://github.com/codersauce/red/issues/539)) ([6305312](https://github.com/codersauce/red/commit/63053129845153065b88d6e3515197d2a8fdb9bb))
- **security:** Update Wasmtime to 48.0.12 ([#538](https://github.com/codersauce/red/issues/538)) ([03f2c26](https://github.com/codersauce/red/commit/03f2c266359bce6323ef15250781d6ad8a5051d0))
- **neotree:** Load expanded folders when restoring the tree ([#531](https://github.com/codersauce/red/issues/531)) ([7a6e707](https://github.com/codersauce/red/commit/7a6e707e72c9b5ebd6d8bef0f61f6fae7fc9aafc))
- **revide:** Keep editor focus stable for early keyboard dispatch ([ccf0ff7](https://github.com/codersauce/red/commit/ccf0ff7b92e58b053e3fd6fe784e10bcf75d646d))
- **packaging:** Update Scoop and Arch packages to v0.16.3 ([#527](https://github.com/codersauce/red/issues/527)) ([d6baca2](https://github.com/codersauce/red/commit/d6baca2dcc5f369b2a16502e67c69dcdc1a24a10))

### Performance

- **revide:** Reduce allocations and redraws while typing ([#530](https://github.com/codersauce/red/issues/530)) ([b50527b](https://github.com/codersauce/red/commit/b50527b72fb340b60c25276bc29c887fc504c9fd))
- **lsp:** Speed up breadcrumbs and size queued document text accurately ([#529](https://github.com/codersauce/red/issues/529)) ([9887f40](https://github.com/codersauce/red/commit/9887f406e619eaad4c4599b5841a01e524690364))
- **revide:** Reduce typing latency and scrolling overdraw ([#528](https://github.com/codersauce/red/issues/528)) ([a5993d1](https://github.com/codersauce/red/commit/a5993d19f14512a53d13c4b1a9833dc3556827d5))
- **revide:** Avoid filling the grid under an opaque scrolling pane ([49565a2](https://github.com/codersauce/red/commit/49565a20eed100f93f86d1af9e3fc8d40679ab91))
- **revide:** Skip repeated opaque fills in the scrolling layer ([4be790b](https://github.com/codersauce/red/commit/4be790b403dcadcc3abd49ca79ac64075ed8b326))
- **revide:** Route plain Linux keys after input method enablement ([cd9f807](https://github.com/codersauce/red/commit/cd9f8078bd44f58b6cdac93a273c221acbe587b2))
- **revide:** Reuse static line shapes and accessible text measurements ([912643c](https://github.com/codersauce/red/commit/912643c9595926979abbaca53fa241d4b5117f5a))
- **plugins:** Skip disk scans on unsaved edits and duplicate guide queries ([676cd73](https://github.com/codersauce/red/commit/676cd735fa544c6f1e81454f55746957fbaba94b))
- **editor:** Share unchanged viewport rows and adjacent edit snapshots ([3fed1ff](https://github.com/codersauce/red/commit/3fed1ff20e4c401326b29e28087c06685d62e257))
- **lsp:** Skip document discovery when no client can be ready ([2dab9c9](https://github.com/codersauce/red/commit/2dab9c918a875235565d1fbebef72fb3b506804d))
- **revide:** Yield stale animation frames published before key dispatch ([79248c5](https://github.com/codersauce/red/commit/79248c5d805a2abb4679828208499be0ff44bc93))
- **revide:** Reuse ASCII glyph layouts within each paint ([23bb14e](https://github.com/codersauce/red/commit/23bb14e9b965f06c2f49c54add7bbfa60946c743))
- **revide:** Let pending keys preempt stale animation draws ([141cabb](https://github.com/codersauce/red/commit/141cabbf8fe964742da1ba4a614e342bef89478d))
- **revide:** Coalesce redraws across queued character input ([d5c681a](https://github.com/codersauce/red/commit/d5c681a42f460e204a3d977a62a187f105151aed))
- **revide:** Pace scroll and cursor animation on a shared deadline ([ae0d648](https://github.com/codersauce/red/commit/ae0d64804c8d4813f7a49c24c36a1502801da71f))
- **revide:** Dispatch plain keys early and coalesce unread frame wakes ([86932c1](https://github.com/codersauce/red/commit/86932c1745ee08077ba2664214a78eaad55e69a8))
- **revide:** Skip ink hidden by the scrolling viewport ([89c90a2](https://github.com/codersauce/red/commit/89c90a209be70ea2188c6e0e37b764fbfe6ce68b))
- **revide:** Baseline native latency and compare Rust frontends ([99cb7aa](https://github.com/codersauce/red/commit/99cb7aae299c64d040112a5ee72cb3b55a3a54e7))

### Documentation

- **revide:** Measure display variability and Linux and Windows performance ([65e28a8](https://github.com/codersauce/red/commit/65e28a8cdb7951dfe67b6338a95e1515ad414642))
- **revide:** Record the 16.7 ms typing trials and repeatability gap ([a975069](https://github.com/codersauce/red/commit/a975069e984214cdeecd3424b6f463153cf50cff))
- **revide:** Compare timer and display link scheduling with VSync ([694ac12](https://github.com/codersauce/red/commit/694ac12fa50d54c6dae269b7d38e17624b90db24))
- **revide:** Record Metal timing and animation scheduling results ([d9e4820](https://github.com/codersauce/red/commit/d9e48202730a49f8f4d328e9f54a41f5257e6f04))

### Testing

- **plugins:** Wait for the RPC edit to finish before the next command ([#554](https://github.com/codersauce/red/issues/554)) ([5da5f2e](https://github.com/codersauce/red/commit/5da5f2e1e198b32cf39fd60a1d605699901e8971))
- **plugins:** Expect the bundled Git refresh regression test ([9b57917](https://github.com/codersauce/red/commit/9b579172ff73a8bf2bde4475da572237279082b3))
- **revide:** Compare status icons at matching pixel coordinates ([120ff1e](https://github.com/codersauce/red/commit/120ff1ef5cab0c64f07d96e32fb297d1bb67691a))
- **revide:** Separate display configurations and report typing stages ([3966f18](https://github.com/codersauce/red/commit/3966f180353482f82511550eb9307ea90197d521))
- **revide:** Measure fixed-cadence typing against a 16.7 ms budget ([3ed689b](https://github.com/codersauce/red/commit/3ed689b9a9233a600c0830e429c5dd8ed34c08d3))
- **revide:** Measure motion cadence and outstanding presentations at dispatch ([d8fc916](https://github.com/codersauce/red/commit/d8fc91621fa2940d9d0361decb12b4a20d84766b))
- **revide:** Measure Metal completion and fixed-cadence input separately ([6d372ad](https://github.com/codersauce/red/commit/6d372ad83741241f84f8c455c6929eff87c4bb58))
- **revide:** Compare drawable waits and stale frames across runs ([ba3ba12](https://github.com/codersauce/red/commit/ba3ba12e9d704c5e825da66662b7cd54037746b1))
- **revide:** Report keyboard routing and burst redraws ([11df969](https://github.com/codersauce/red/commit/11df969e6c62b167b631d917ba8507d2fe71e785))
- **revide:** Measure actual input routes and announce foreground runs ([fc7a5a7](https://github.com/codersauce/red/commit/fc7a5a7a47185de3b0d82b2401c5838a5d33823b))

## [0.16.3](https://github.com/codersauce/red/compare/v0.16.2...v0.16.3)

### Features

- **revide:** Keep desktop releases in sync and install verified updates on quit ([#525](https://github.com/codersauce/red/issues/525)) ([168b905](https://github.com/codersauce/red/commit/168b90593b47c872b78ca577b5d3c89682ee52d4))

### Bug Fixes

- **packaging:** Update Scoop and Arch packages to v0.16.2 ([#524](https://github.com/codersauce/red/issues/524)) ([cd81195](https://github.com/codersauce/red/commit/cd81195578ac7b79463c705ec0b5563d9bb18941))

## [0.16.2](https://github.com/codersauce/red/compare/v0.16.1...v0.16.2)

### Features

- **lsp:** Advertise hover navigation to Rust Glancer ([#522](https://github.com/codersauce/red/issues/522)) ([466e29a](https://github.com/codersauce/red/commit/466e29ad2003a2ae019f6b2dc1bd18a5f5490f7f))

### Bug Fixes

- **neotree:** Restore the full tree after search navigation ([#521](https://github.com/codersauce/red/issues/521)) ([6254aa8](https://github.com/codersauce/red/commit/6254aa88cd9d97e4a274905e16318c0ec0507629))
- **editor:** Keep wrapped context visible when jumping to the last line ([#520](https://github.com/codersauce/red/issues/520)) ([fa867c2](https://github.com/codersauce/red/commit/fa867c29df5d1f92c699852ae0b5f0766e7ca36b))
- **packaging:** Update Scoop and Arch packages to v0.16.1 ([#519](https://github.com/codersauce/red/issues/519)) ([3a5fa51](https://github.com/codersauce/red/commit/3a5fa51a722074346bfbc7cee114310ac002e946))

## [0.16.1](https://github.com/codersauce/red/compare/v0.16.0...v0.16.1)

### Bug Fixes

- **lsp:** Mark code action requests as explicitly invoked ([#517](https://github.com/codersauce/red/issues/517)) ([2fbb8c2](https://github.com/codersauce/red/commit/2fbb8c2662f40c192b08332b4f700cf3a151549f))
- **editor:** Update the visible cursor when accepting completions ([#516](https://github.com/codersauce/red/issues/516)) ([7c9db59](https://github.com/codersauce/red/commit/7c9db599bb3330e0af1ae1e72f4bad1bb6996229))
- **lsp:** Keep the cursor on its text across workspace edits ([#515](https://github.com/codersauce/red/issues/515)) ([1dff900](https://github.com/codersauce/red/commit/1dff9000e7a1d6d3351643b45ffc565084c24bd0))
- **packaging:** Update Scoop and Arch packages to v0.16.0 ([#514](https://github.com/codersauce/red/issues/514)) ([b49b5a6](https://github.com/codersauce/red/commit/b49b5a6638dc382459862be432db2ace60479b37))

## [0.16.0](https://github.com/codersauce/red/compare/v0.15.1...v0.16.0)

### Features

- **lsp:** Look up type definitions when focusing a hover without links ([#512](https://github.com/codersauce/red/issues/512)) ([6a99259](https://github.com/codersauce/red/commit/6a99259a5435392b18d63e9ffe48807a6ad00885))
- **lsp:** Offer to install missing rust-analyzer from Messages ([#509](https://github.com/codersauce/red/issues/509)) ([7186cee](https://github.com/codersauce/red/commit/7186cee17ce1e089712295fbb749a595097e62c0))
- **editor:** Focus hovers with K and jump to rust-analyzer type links ([#511](https://github.com/codersauce/red/issues/511)) ([f69ac29](https://github.com/codersauce/red/commit/f69ac291b1dec1dab5078008dad82424337cf313))

### Bug Fixes

- **editor:** Save on formatter errors and keep code action feedback visible ([#510](https://github.com/codersauce/red/issues/510)) ([4cad2e6](https://github.com/codersauce/red/commit/4cad2e6ffb396c49cbb3554c6e9033a3e18426eb))
- **packaging:** Update Scoop and Arch packages to v0.15.1 ([#508](https://github.com/codersauce/red/issues/508)) ([aa398f0](https://github.com/codersauce/red/commit/aa398f037ea58b3047033949ea0aef1f75056b20))

## [0.15.1](https://github.com/codersauce/red/compare/v0.15.0...v0.15.1)

### Features

- **revide:** Reopen the last project and add Close Project ([#502](https://github.com/codersauce/red/issues/502)) ([f4d3085](https://github.com/codersauce/red/commit/f4d308505fd8131b159e319cf771c52f0d4d90e9))

### Bug Fixes

- **revide:** Discover macOS development tools on desktop launch ([#503](https://github.com/codersauce/red/issues/503)) ([90c4acb](https://github.com/codersauce/red/commit/90c4acb99c32cdc0c7e871229d30312205512141))
- **lsp:** Explain server failures and retry failed launches on reload ([#506](https://github.com/codersauce/red/issues/506)) ([df3a032](https://github.com/codersauce/red/commit/df3a032c23e98ef254d92e5efc0d6d0a8e1a745b))
- **config:** Identify failed languages and wrap diagnostic details ([#505](https://github.com/codersauce/red/issues/505)) ([0e6b707](https://github.com/codersauce/red/commit/0e6b7071bf9af1d9354bf7bce4435175e8e0c09f))
- **revide:** Load approved native grammars in signed macOS builds ([#504](https://github.com/codersauce/red/issues/504)) ([b283795](https://github.com/codersauce/red/commit/b2837957cd04720ded69e365e8e988b629dbd176))
- **packaging:** Update Scoop and Arch packages to v0.15.0 ([#501](https://github.com/codersauce/red/issues/501)) ([5b1beae](https://github.com/codersauce/red/commit/5b1beae02810d14495b9d1202694bf34a795c623))

### Continuous Integration

- Share Windows release caches across checkout drives ([#500](https://github.com/codersauce/red/issues/500)) ([520c638](https://github.com/codersauce/red/commit/520c6381e7a6e0148a0e5b37b19483f249f1ecfc))
- Route fast Windows release builds to WarpBuild ([#499](https://github.com/codersauce/red/issues/499)) ([1f77578](https://github.com/codersauce/red/commit/1f77578dd14c99ee4e1eef32e17c8be5f542c3c6))
- Speed up Intel macOS builds on fast release PRs ([#498](https://github.com/codersauce/red/issues/498)) ([6142672](https://github.com/codersauce/red/commit/6142672b037b77d007f12eff8eca76403e20a0b4))

## [0.15.0](https://github.com/codersauce/red/compare/v0.14.0...v0.15.0)

### Features

- **languages:** Detect filetypes automatically in Red and Revide ([#493](https://github.com/codersauce/red/issues/493)) ([dcabf7a](https://github.com/codersauce/red/commit/dcabf7a80f6ced1d55d18ae3b8c39fd46f40b4f0))
- **languages:** Bundle Python support in Red ([#494](https://github.com/codersauce/red/issues/494)) ([e509331](https://github.com/codersauce/red/commit/e50933173c4c1fb5af319578fc5fe15f2b59da07))
- **revide:** Add a native desktop frontend for Red ([#491](https://github.com/codersauce/red/issues/491)) ([0621bc7](https://github.com/codersauce/red/commit/0621bc700ef2c65f754078d60186404f114f8dbc))
- **vim:** Increment and decrement numbers with Ctrl-A and Ctrl-X ([#490](https://github.com/codersauce/red/issues/490)) ([b19548b](https://github.com/codersauce/red/commit/b19548b653ed22aa0a4a02fbd87286ce33a7a99e))

### Bug Fixes

- **release:** Access Revide signing credentials in the release job ([#495](https://github.com/codersauce/red/issues/495)) ([e7cbb4e](https://github.com/codersauce/red/commit/e7cbb4e0745c46d29aae74752ed7578e12a426c4))
- **agent:** Keep edit counts and review jumps consistent ([#489](https://github.com/codersauce/red/issues/489)) ([8e47da8](https://github.com/codersauce/red/commit/8e47da8e6c5880f7f217ca2cd378d37d3840a446))

### Continuous Integration

- Reduce duplicate builds and add opt-in fast runners for PRs ([#496](https://github.com/codersauce/red/issues/496)) ([b7e7999](https://github.com/codersauce/red/commit/b7e799965f97872d1a3358eb76e7cd630310f1ba))
- **release:** Ship Revide desktop packages and notarize both Mac builds ([#492](https://github.com/codersauce/red/issues/492)) ([4a1452d](https://github.com/codersauce/red/commit/4a1452d3cedbb01bfcd3688f66df81c2e733ca64))

## [0.14.0](https://github.com/codersauce/red/compare/v0.13.1...v0.14.0)

### Features

- **agent:** Run Claude Code commands in trusted workspaces ([#487](https://github.com/codersauce/red/issues/487)) ([99ea69b](https://github.com/codersauce/red/commit/99ea69b98d6c1713142e4ebfcc0ae021cb9b68dc))
- **agent:** Run Codex commands in trusted workspaces and follow editor changes ([#486](https://github.com/codersauce/red/issues/486)) ([777f7b7](https://github.com/codersauce/red/commit/777f7b7d465ce87db64446fa56bef42b8960c78e))
- **neotree:** Toggle the tree for the active file’s workspace ([#485](https://github.com/codersauce/red/issues/485)) ([5cc1285](https://github.com/codersauce/red/commit/5cc1285f828dc5d5bf909279da53cc4ad7fb12a9))

### Bug Fixes

- **packaging:** Bump Scoop and AUR to v0.13.1 ([#483](https://github.com/codersauce/red/issues/483)) ([1ca5b15](https://github.com/codersauce/red/commit/1ca5b15e9ffe9b3a0453e899ef3b98a250844c1e))

## [0.13.1](https://github.com/codersauce/red/compare/v0.13.0...v0.13.1)

### Features

- **plugin:** Install the plugin skills for Claude Code and cover the API's pitfalls ([#477](https://github.com/codersauce/red/issues/477)) ([9759419](https://github.com/codersauce/red/commit/9759419b3ff0934eb24cad6d322b8cac17040690))

### Bug Fixes

- **helix:** Record editor-level jumps in the Helix jumplist ([#480](https://github.com/codersauce/red/issues/480)) ([f178e56](https://github.com/codersauce/red/commit/f178e567105891bf95c3fd7dc7933305302080d4))
- **packaging:** Bump Scoop and AUR to v0.13.0 and ship license notices ([#476](https://github.com/codersauce/red/issues/476)) ([3197c85](https://github.com/codersauce/red/commit/3197c85d160a9d01ae6896c2ae31580c5a2a5437))

## [0.13.0](https://github.com/codersauce/red/compare/v0.12.0...v0.13.0)

### Features

- **editor:** Add Helix editing mode, compiled in and off by default ([3d624c5](https://github.com/codersauce/red/commit/3d624c5259544f27cdba72704a5ed79c272e66f3))
- **editor:** Render Markdown blocks and preview Git diffs side by side ([#450](https://github.com/codersauce/red/issues/450)) ([01919e5](https://github.com/codersauce/red/commit/01919e5c0567868feac99f1d703266291350b9f2))
- **agent:** Support Claude Code in the Agent pane ([#471](https://github.com/codersauce/red/issues/471)) ([62627a3](https://github.com/codersauce/red/commit/62627a3cc61d01acc9447a5c68bfb916664f1c31))
- **agent:** Add backend-neutral fields to agent plugin events ([#455](https://github.com/codersauce/red/issues/455)) ([d3ccbb8](https://github.com/codersauce/red/commit/d3ccbb8a34202cac374862d6cea2775114c7a210))
- **agent:** Adapt the bundled Lua plugin and SDK to neutral agent events ([3fea29e](https://github.com/codersauce/red/commit/3fea29e9f9b53fe1438859fc560a3c3a0af3afa0))
- **editor:** Configure tab stops and indentation ([#463](https://github.com/codersauce/red/issues/463)) ([a05bf96](https://github.com/codersauce/red/commit/a05bf96fc265707c947b12608cb9c7bff93d39ba))
- **editor:** Use Vimlet for single-line input ([#462](https://github.com/codersauce/red/issues/462)) ([b04d8d4](https://github.com/codersauce/red/commit/b04d8d459fbc7faef1c0942f13b64bcb85d4cf15))
- **plugins:** Migrate bundled plugins to Lua and ship an authoring SDK ([#465](https://github.com/codersauce/red/issues/465)) ([80596d1](https://github.com/codersauce/red/commit/80596d1463c904cf761e685dd5b3ec006c528c41))
- **editor:** Use Vimlet for file and embedded editing ([#461](https://github.com/codersauce/red/issues/461)) ([8a53255](https://github.com/codersauce/red/commit/8a53255d6c601417cf1254b0b85e354e189d1085))
- **theme:** Add terminal-aware light and dark themes ([#456](https://github.com/codersauce/red/issues/456)) ([51cffbf](https://github.com/codersauce/red/commit/51cffbf65f6e5ed677a74be8f6545021e141b514))
- **session:** Restore unnamed scratchpads on reopen ([#460](https://github.com/codersauce/red/issues/460)) ([fc1ed44](https://github.com/codersauce/red/commit/fc1ed448d1ef385908536f530bba5178c394612c))
- **picker:** Remember filters per Git checkout ([#457](https://github.com/codersauce/red/issues/457)) ([6cd63fb](https://github.com/codersauce/red/commit/6cd63fb281a43c17453fac7fa29513555c50dd46))
- **agent:** Add backend-neutral fields to agent plugin events ([f52ddb7](https://github.com/codersauce/red/commit/f52ddb7abca2c39c65d1de108fd756c319d0b889))
- **agent:** Add CodexBackend behind the AgentBackend interface ([3fd5241](https://github.com/codersauce/red/commit/3fd5241e840d97dac3b5555b41246da93d5b01e8))
- **agent:** Add the Ledger and a scripted backend for tests ([f92a8b7](https://github.com/codersauce/red/commit/f92a8b71c57d2caf099af9376816d6bfa3f55b6e))
- **agent:** Add the backend-neutral ids, events and AgentBackend trait ([be24fc6](https://github.com/codersauce/red/commit/be24fc67aa3f2e09957410fbe4a38dc18f24d5cd))
- **theme:** Add a light version of the red theme ([#449](https://github.com/codersauce/red/issues/449)) ([1f683dc](https://github.com/codersauce/red/commit/1f683dc1f6b4237f667ba85826d8182018299114))

### Bug Fixes

- **helix:** Parse HTML tags in Markdown as one combined tree ([#474](https://github.com/codersauce/red/issues/474)) ([d7cdea2](https://github.com/codersauce/red/commit/d7cdea26e106141a06d71516a0c9e1528dcbe8a0))
- **helix:** Accept both path separators in Windows prompt completions ([c713045](https://github.com/codersauce/red/commit/c713045201037fcca1d103f886a68e8f92fec93e))
- **helix:** Address review findings and CI failures ([87d3a03](https://github.com/codersauce/red/commit/87d3a03f565ba4f0ac0f682a3caf57641d3b8c27))
- **agent:** Retain the pane conversation when inline assist restarts ([5d948ee](https://github.com/codersauce/red/commit/5d948ee38ed14945433c4d5652d80d2845e30e1c))
- **agent:** Settle worker loss before starting an inline follow-up ([56be4da](https://github.com/codersauce/red/commit/56be4dabb3cd1d65e6d0550730c93c6bdfd5bcad))
- **agent:** Revoke tools before deferred worker loss cleanup ([f337820](https://github.com/codersauce/red/commit/f3378205002766d3cf1b679935abb217ef7f89f9))
- **agent:** Revoke stopped tools and recover from rejected interrupts ([#470](https://github.com/codersauce/red/issues/470)) ([fbdb5f4](https://github.com/codersauce/red/commit/fbdb5f470e8c0dca54b7435c2d89f90fc4031a78))
- **editor:** Quit only after the requested write succeeds ([#469](https://github.com/codersauce/red/issues/469)) ([b9c540f](https://github.com/codersauce/red/commit/b9c540f72f49226c2f7d992604f8f80c86baf6f6))
- **agent:** Bind save approvals to the buffer and live tool call ([#468](https://github.com/codersauce/red/issues/468)) ([56eee90](https://github.com/codersauce/red/commit/56eee901f919d3d3fe5e8cd0c410d23300579414))
- **buffer:** Prevent competing saves from overwriting edits ([#467](https://github.com/codersauce/red/issues/467)) ([3823e22](https://github.com/codersauce/red/commit/3823e22cfa89637238041546c358df9406f670ab))
- **editor:** Handle split color replies and preserve Fish highlighting after jumps ([#464](https://github.com/codersauce/red/issues/464)) ([1591667](https://github.com/codersauce/red/commit/15916672eadd5bba8c52f292dcabaddb7a693b2a))
- **agent:** Hold queued prompts when a session switch fails ([#458](https://github.com/codersauce/red/issues/458)) ([6d6fd3f](https://github.com/codersauce/red/commit/6d6fd3fe771d7ae3bc5c404e8d103a64c956ba92))
- **agent:** Keep today's loss reporting at agent command sites ([e94640c](https://github.com/codersauce/red/commit/e94640cb7b2491401a6b528b90743b86cfd89f9d))
- **agent:** Report a lost worker as query-only exactly when only queries started it ([ee11d53](https://github.com/codersauce/red/commit/ee11d53ccd4e51ff7418cba104a4522dba7dd379))
- **security:** Keep local Claude settings out of git ([#444](https://github.com/codersauce/red/issues/444)) ([44cf2e4](https://github.com/codersauce/red/commit/44cf2e477f525d8bc420aab6347b33ff2d052eb1))
- **packaging:** Drop ripgrep and bump Scoop and AUR to v0.12.0 ([#443](https://github.com/codersauce/red/issues/443)) ([3a3c07b](https://github.com/codersauce/red/commit/3a3c07b28acc5cd03820d509b0606e855c754c95))

### Documentation

- Document Helix editing and mention Claude Code in installers ([#473](https://github.com/codersauce/red/issues/473)) ([0b90532](https://github.com/codersauce/red/commit/0b90532bcee1c0c292127ae139575da9cfbb479e))

### Refactoring

- **agent:** Move Codex behind a backend-neutral interface ([#454](https://github.com/codersauce/red/issues/454)) ([370c8d6](https://github.com/codersauce/red/commit/370c8d6f4c59ea33e098acde28f3237cde87ca94))
- **agent:** Type the Codex event payloads ([#453](https://github.com/codersauce/red/issues/453)) ([89b48a8](https://github.com/codersauce/red/commit/89b48a8b8466eecd90f925ff24b8189f9339478a))
- Give editor state clear owners and enforce module boundaries ([#466](https://github.com/codersauce/red/issues/466)) ([14bd835](https://github.com/codersauce/red/commit/14bd835be63f015404a88a22a539d2bc34d35a2d))
- **agent:** Hide the Codex wire module from the public docs ([a3c9b08](https://github.com/codersauce/red/commit/a3c9b08035a4924c9afeeeff8154e1f3fa1119a3))
- **agent:** Flip the editor to the AgentBackend interface ([4abab0e](https://github.com/codersauce/red/commit/4abab0e8cb63cca743120cd266f185134577f84f))
- **agent:** Extract the editor agent event loop and commands ([217b2fa](https://github.com/codersauce/red/commit/217b2faab22a22e04961be2895d8acc219d7ce60))
- **agent:** Carry the Red turn id through the Codex tool host ([3bd7a6d](https://github.com/codersauce/red/commit/3bd7a6df60ac648091f5ce8c57c123e15338c058))
- **agent:** Move workspace and executable helpers out of codex ([3f5c19e](https://github.com/codersauce/red/commit/3f5c19e97d0692206c1563f0e8ba3c8a83e28a80))
- **agent:** Type the Codex event payloads ([4f5c1d1](https://github.com/codersauce/red/commit/4f5c1d1d1ab5fcd3f1ae1accede2faa17f60f8d6))

### Testing

- **helix:** Make two Helix tests independent of Windows path and line-ending defaults ([2bbb9c1](https://github.com/codersauce/red/commit/2bbb9c16c274a637ed042081cb69ac9a7cc9b450))
- **agent:** Use absolute workspace roots on Windows ([cbdafb0](https://github.com/codersauce/red/commit/cbdafb0c0ee52f8165d335399ee1b22e64ff2bbd))
- **agent:** Drive editor agent tests through one helper ([e7a7105](https://github.com/codersauce/red/commit/e7a71057a046502e1a3d14dadc44d76558fed7e1))
- **agent:** Pin agent plugin payloads before typing them ([167f5da](https://github.com/codersauce/red/commit/167f5dad49b305164502467e7b6e9ae485077d6f))

### Other

- Open cm6 language cases under their file name in Red's runner

The previous commit left this out, so CI replayed language cases as plain
text. ([a903f54](https://github.com/codersauce/red/commit/a903f54c83c3400ea136aee490d36e5624da997d))
- Replay helix-cm6 Markdown and code suites against Helix

Language cases open as example.md, example.rs and so on, with only the
needed grammars built for the Helix oracle. Language suite ids get a suite
prefix, since the hand suite has a sample named code. Full runs include
md and code; the baseline lists the remaining differences. ([9a8199b](https://github.com/codersauce/red/commit/9a8199bbd13d177d8570a6582d4b209b57d7d656))
- Match Helix language edits: indent units, backspace pairs, linewise change

- Use Helix's default indent unit per language (two spaces for Markdown,
  TypeScript, JSON, TOML, Bash...) when neither the document nor the
  configuration sets one.
- Backspace deletes both characters of an auto-pair and whole indent units
  in leading whitespace, as Helix's delete_char_backward does.
- Linewise change reopens the line with the syntax indent of a new line.
- Tree-sitter motions with nothing to visit still set their direction.
- Leaving an append on a blank opened line restores the append selection
  after dropping the indent. ([650d6a0](https://github.com/codersauce/red/commit/650d6a03d181eba65a5312b81dde7ead693765f4))
- Run Helix typed commands from the command line in Helix mode

Add :sort with -r and -i, :reflow, :pipe, :pipe-to, :insert-output,
:append-output, :earlier and :later, and make :N and :goto N move every
selection to the start of the line, never past the last line with
content, saving a jump first. Typed commands keep the current mode.
Other host line jumps keep their column. Clears 137 helix-cm6
differences.

Co-Authored-By: Claude <noreply@anthropic.com> ([05ca7bd](https://github.com/codersauce/red/commit/05ca7bdf0ae5d80720992fc94c84aa3f25e8d5ed))
- Cache helix-cm6 Helix results per suite in CI

Running Helix on every case takes about 45 minutes on a hosted runner,
close to the job's limit. Cache results per suite so pull requests and
full runs share them, save under a new key each run so later suites are
kept, and allow 90 minutes for a run without cached results.

Co-Authored-By: Claude <noreply@anthropic.com> ([2f07da9](https://github.com/codersauce/red/commit/2f07da962c641db2b63c16a540195771b28d5a0e))
- Keep backward grapheme boundaries inside Indic conjuncts

unicode-segmentation 1.12 can step back past several clusters inside a
Devanagari conjunct (GB9c), so a selection's cursor jumped to the word
start and motions such as w and miw stopped after one letter. Walk
forward from the crate's answer, whose forward boundaries are correct.
Clears 22 helix-cm6 differences. The baseline now notes the cases where
Helix itself keeps the crate's result, and the other accepted ones.

Co-Authored-By: Claude <noreply@anthropic.com> ([3d5096f](https://github.com/codersauce/red/commit/3d5096f2c1f63f679e8e48445e7babdc3801575d))
- Match Helix indentation when opening lines and leaving Insert

Opening a line in plain text now uses the current line's indent level in
whole indent units, including above the first line. Leaving Insert removes
the whitespace of a line the session only opened, as Helix's
try_restore_indent does, and indent detection counts a whitespace-only
final line like Helix. Clears 73 helix-cm6 differences.

Co-Authored-By: Claude <noreply@anthropic.com> ([a0621a6](https://github.com/codersauce/red/commit/a0621a6132bb6380c120145246782b53317bee2d))
- Insert the character of unbound modified keys in Helix Insert mode

Helix inserts the character of a Ctrl or Alt key that has no Insert-mode
binding, auto-pairing brackets and quotes as usual. Felix dropped them.
Clears 105 helix-cm6 differences.

Co-Authored-By: Claude <noreply@anthropic.com> ([7180efb](https://github.com/codersauce/red/commit/7180efb1b5524ee142d043ff036dff8f6ea01150))
- Indent plain text with a tab in Helix mode

Helix indents a document with a tab when neither its contents nor a
language configuration choose otherwise. Felix used Red's 4-space default
instead. Apply the tab only to .txt, .text and extensionless files without
configured indentation, so files whose language Red does not recognize
keep their current width. Clears 334 helix-cm6 differences.

Co-Authored-By: Claude <noreply@anthropic.com> ([ec58c19](https://github.com/codersauce/red/commit/ec58c1982411484ba92073b3d3685bcd8838ab25))
- Compare Felix with Helix on generated helix-cm6 key sequences

Export helix-cm6's hand and fuzz cases from a pinned checkout at run time,
record Helix 25.07.1's final state with a trimmed integration test, and
replay each case through Red's document input path. A baseline lists the
813 of 19,811 cases that currently differ; CI fails on any other change.

Co-Authored-By: Claude <noreply@anthropic.com> ([d090963](https://github.com/codersauce/red/commit/d090963cc8bbc3ab57324f3661e3f23701a9bcb1))
- Match Helix tutor increment, comment and split commands ([137dfd1](https://github.com/codersauce/red/commit/137dfd1309e9c944ed44a1a1de7bf996fc9b912a))
- Expand Felix document editing across syntax, shells and navigation

Implement syntax-tree selections and surrounds, shell operators, chronological history, view and window commands, and the agreed Red-native bindings. Compare the new behavior against Helix 25.07.1 and keep recursive Vim dispatch within its existing stack budget. ([3d79f15](https://github.com/codersauce/red/commit/3d79f15a9718d20910659726fe4491f1b4436af5))
- Record and replay Helix macros across document windows ([7e58f6e](https://github.com/codersauce/red/commit/7e58f6e71e7c45cc79498c4c72a62595bb48d90d))
- Complete Helix register copying, named search and primary clipboard support ([8f3c1cc](https://github.com/codersauce/red/commit/8f3c1ccac8fff398de66ae2a9d942cfc645011ba))
- Support named Helix registers and Insert-mode register insertion ([52aa843](https://github.com/codersauce/red/commit/52aa84385bcea53f9bc3329578c3be7af260522c))
- Record Linux acceptance for Felix milestone one ([bc52e49](https://github.com/codersauce/red/commit/bc52e49a7d216f318101c98681c11fd497c845c4))
- Finish Felix milestone-one conformance and document integration ([c45a52f](https://github.com/codersauce/red/commit/c45a52f4790dadadcce303b4049650dd2eea8ab6))
- Exercise illustrated README input and record the Vim backport comparison ([6e86868](https://github.com/codersauce/red/commit/6e86868244ba7d410f4aa9d0ad8b2421e9455d6a))
- Reuse Markdown image pixels during editing and scrolling ([7733e37](https://github.com/codersauce/red/commit/7733e37c6ae8fcf5fc6118428b44c526898df053))
- Record Felix input latency acceptance and verify paced terminal bursts ([006d3ab](https://github.com/codersauce/red/commit/006d3abe0ea182d114ede4479a5e3dde27dd209d))
- Load the edit replay trace parser with Python safe-path mode enabled ([6fb46c0](https://github.com/codersauce/red/commit/6fb46c0b8963e4ada63c70ba4bc6c975f8d2ed2f))
- Check optional dependency names independently of checkout paths ([a1a9950](https://github.com/codersauce/red/commit/a1a9950992d0e1794aa55ee3d206cef749522267))
- Verify workspace motion reaches the editor beside the tree and agent panes ([fa4d15b](https://github.com/codersauce/red/commit/fa4d15bc82c3d4626a6aca13ab2823a961897299))
- Replay and verify portable Felix input workloads against frozen limits ([dafac00](https://github.com/codersauce/red/commit/dafac006b2ae382081768e390498d4deb6a744be))
- Keep Felix edits at native jump destinations and guard redraw reuse ([9ff7afd](https://github.com/codersauce/red/commit/9ff7afd5aa4e27adfb221359204598761bf26ab0))
- Reuse unchanged Markdown injection styles and projected table layouts ([8f8e8f4](https://github.com/codersauce/red/commit/8f8e8f4fa343d776c0974d9f781aca9ea2758c1f))
- Redraw changed Felix document windows and ordinary cursor rows ([76b4c62](https://github.com/codersauce/red/commit/76b4c62236a7b1d0ceb56c25e1ffa03be80d29b6))
- Freeze single-cursor latency comparison rules before optimization ([a984491](https://github.com/codersauce/red/commit/a984491817802ed9fc63e10ca7858936dd46a963))
- Measure ordinary input through completed terminal frames and verify saved edits ([43b67bb](https://github.com/codersauce/red/commit/43b67bb8ec268f7ce400c4a1c3ee0eeaf557e318))
- Plan measured Helix input latency improvements for milestone one ([6096a6d](https://github.com/codersauce/red/commit/6096a6d1886576050bb07b36bf7fb41285fe7537))
- Match Helix counted motions and preserve Felix selections across editor views ([8108307](https://github.com/codersauce/red/commit/81083077a3387d38dd856f2c3ad950500d84b6bb))
- Freeze historical Felix scaling budgets and verify candidate workloads ([104d790](https://github.com/codersauce/red/commit/104d7904ef0485487f868375d9c6333a7727c20d))
- Expand and edit mirrored snippet stops at every Felix selection ([6b054a8](https://github.com/codersauce/red/commit/6b054a8cf7c1a3c5c139fc9115582838367e22c2))
- Match Helix newline indentation, paired cursors and Insert line boundaries ([9cc192b](https://github.com/codersauce/red/commit/9cc192be82fb22271cf53e1864f695ec20017cef))
- Preserve multi-selection clipboard yanks and verify cross-document completion replay ([68f5324](https://github.com/codersauce/red/commit/68f53249da2d2b670b713873b619a354162acd8a))
- Run both Felix reference suites on the same pushed revision ([3241928](https://github.com/codersauce/red/commit/3241928f9d66dfd9218aa38699916ea018fde685))
- Batch the remaining Felix M1 work into one acceptance handoff ([24a5b0a](https://github.com/codersauce/red/commit/24a5b0af208c1b77ce735a2eff8b2869ae3b45ec))
- Match Helix selection copies at line boundaries and preserve selection errors ([e91d601](https://github.com/codersauce/red/commit/e91d6017e5e76344feec5c371b3081355089e241))
- Match Helix argument motions and counts across document keymaps ([678a7ff](https://github.com/codersauce/red/commit/678a7ffa7b4828b73f0f11331db50248b841f3e5))
- Select complete Helix logical lines across mixed line endings ([573d125](https://github.com/codersauce/red/commit/573d125e6c5ca2bad0fcdcb391323271e2ea38f4))
- Match Helix horizontal scrolling and caret placement on unwrapped Unicode ([6f9a4db](https://github.com/codersauce/red/commit/6f9a4db00abbaee3c6db7f5af18d7a29a9595737))
- Preserve Helix cursor stops on zero-width graphemes ([683bf75](https://github.com/codersauce/red/commit/683bf754ce5f0121d96fafe171392c3a1d087882))
- Match Helix cursor columns across wrapped Unicode text and logical lines ([16e513c](https://github.com/codersauce/red/commit/16e513cdd722719e357e1ab142c9771ec0ea25f5))
- Keep counts active inside Helix goto and match prefixes ([3c8d925](https://github.com/codersauce/red/commit/3c8d925d8701ebe25cc5b8c5ba18dc7ecdae5367))
- Match Helix selections for nested delimiters, quotes and paragraph boundaries ([ab879aa](https://github.com/codersauce/red/commit/ab879aa69d3c22cafc59b800cc505271a851c756))
- Compare search and paging across wrapped rows and split views ([f1af459](https://github.com/codersauce/red/commit/f1af4591db1830d4642ea29862117cafb764cc4f))
- Complete Helix search history with Tab and match the prompt viewport ([d39f927](https://github.com/codersauce/red/commit/d39f927e2530f371f6f5cf8cbbfe2409f17f2900))
- Edit Helix regex prompts and navigate their search history ([53ef0fe](https://github.com/codersauce/red/commit/53ef0fece6adaa3f94d2910c83c351ae55d16ec2))
- Replay accepted Helix completions from their trigger position ([789bce0](https://github.com/codersauce/red/commit/789bce0bdb90fca49d93c41bbd135f0b2eec4506))
- Preview Helix completions at every cursor before applying edits ([0bc035e](https://github.com/codersauce/red/commit/0bc035ef46419ffcf8a1a78b525c70f0a0804278))
- Expand and navigate Helix completion snippets at every selection ([0a6de37](https://github.com/codersauce/red/commit/0a6de379695c60379dd8da1952e2c9675b76a3c9))
- Use a fixed working directory for Helix reference path comparisons ([067c894](https://github.com/codersauce/red/commit/067c89447bd3b2524b07f11ff03735b59212c303))
- Apply accepted Helix text completions at each document selection ([7fe61a6](https://github.com/codersauce/red/commit/7fe61a6c6c406d6181b59b324d0f978d255e2580))
- Preserve Felix insert and undo semantics when dismissing LSP completion ([cd53415](https://github.com/codersauce/red/commit/cd53415cc1af6a501186640eec53d1c6714670a8))
- Prepare an isolated Red config directory for Felix CI ([7fe0f90](https://github.com/codersauce/red/commit/7fe0f90855c6e5e5ed7fc8eacb667c9b16fd6df9))
- Run Felix conformance when the implementation branch is pushed ([e2787cf](https://github.com/codersauce/red/commit/e2787cf3ddf0b892399318a49d63361d935ba959))
- Match Helix register counts and isolate bracketed paste in undo history ([26a62ca](https://github.com/codersauce/red/commit/26a62ca95e8d855e8524bbb88af917791ce3a797))
- Replay counted Helix inserts as one undo step across documents and splits ([45ebc6c](https://github.com/codersauce/red/commit/45ebc6cec1431e0a79be5d63e493b1a45742fac2))
- Restore Helix search previews, history, and jump origins ([63d42ca](https://github.com/codersauce/red/commit/63d42ca433c6f3688f2137ac747a5679e038e6dd))
- Match Helix paging and wrapped vertical motions ([34bf125](https://github.com/codersauce/red/commit/34bf1257bb0399a3cad5f68361075a1c5dceb002))
- Preserve Felix selections across jumps, language-server edits, and file reloads ([fc049cb](https://github.com/codersauce/red/commit/fc049cb314139d4541b414deffdee7e70e7fec56))
- Extend Felix navigation, clipboard, undo, and reference coverage ([1358b50](https://github.com/codersauce/red/commit/1358b50fbe65b8c8a888d218badd78ff87c204ba))
- Add opt-in Felix editing engine, document adapter, and Helix conformance tests ([88aa6fb](https://github.com/codersauce/red/commit/88aa6fbe8ce6a002a22c2f9b0f0ed78b64804aac))
- Document Felix milestone gates and capture the pinned Helix editing trace ([8df3318](https://github.com/codersauce/red/commit/8df33184f852530d0cd4678bea3f5e05694fae3b))
- Keep late Codex events and crashes from breaking the next agent message ([#447](https://github.com/codersauce/red/issues/447))

Signed-off-by: Younes <git@younes.io> ([f02478e](https://github.com/codersauce/red/commit/f02478e30659ad7e1448a0d77f948be60eeb3230))

## [0.12.0](https://github.com/codersauce/red/compare/v0.11.1...v0.12.0)

### Features

- **picker:** Show active search filters as divider badges ([#440](https://github.com/codersauce/red/issues/440)) ([3c793ea](https://github.com/codersauce/red/commit/3c793eaf169e53643d9951202bd87b0d8fe2d78e))
- **search:** Bundle FFF for Find in Files ([#438](https://github.com/codersauce/red/issues/438)) ([63bd293](https://github.com/codersauce/red/commit/63bd293b4983e98db7886563fad5bde14405ba89))

### Documentation

- **release:** Write the v0.12.0 campaign ([#441](https://github.com/codersauce/red/issues/441)) ([989becd](https://github.com/codersauce/red/commit/989becdf2121b8c47e09a7ffa05effa41e3c37a3))

### Other

- Add Nix, Scoop, DEB/RPM and AUR packaging ([#439](https://github.com/codersauce/red/issues/439)) ([d4108f3](https://github.com/codersauce/red/commit/d4108f3d440cc4c4ad13f40ac9d8cd4fba950027))

## [0.11.1](https://github.com/codersauce/red/compare/v0.11.0...v0.11.1)

### Performance

- Reduce cursor redraw work and benchmark native editor navigation ([#436](https://github.com/codersauce/red/issues/436)) ([4906e4f](https://github.com/codersauce/red/commit/4906e4fc14bbfb53ef57f3dd5aa8706c140fbb72))
- Reuse Markdown image pixels during editing and scrolling ([6706f41](https://github.com/codersauce/red/commit/6706f4194acbcc71eaa00b9c58ce756ab911adcb))

## [0.11.0](https://github.com/codersauce/red/compare/v0.10.0...v0.11.0)

### Features

- **editor:** Add a deterministic code explore mode ([#426](https://github.com/codersauce/red/issues/426)) ([1548ed5](https://github.com/codersauce/red/commit/1548ed5b9b6ecfaa640211e1246e2c86437ce4c2))
- **editor:** Remember counted half-page scrolling ([#432](https://github.com/codersauce/red/issues/432)) ([34636a6](https://github.com/codersauce/red/commit/34636a6f06c33155b73edb7c0a942ec916c8c8a8))
- **editor:** Render markdown images inline ([#430](https://github.com/codersauce/red/issues/430)) ([a0391a7](https://github.com/codersauce/red/commit/a0391a73dff37a44bd40dcf4da3ba87e08090f11))
- **cli:** Override config with repeatable -c key=value flags ([#431](https://github.com/codersauce/red/issues/431)) ([ba5e331](https://github.com/codersauce/red/commit/ba5e331d659f29f57ff8eee208ad25900e422c86))
- **editor:** Wrap markdown lines on concealed text ([#429](https://github.com/codersauce/red/issues/429)) ([6562c58](https://github.com/codersauce/red/commit/6562c5806b0207f71a5591a27f4c8975f6709b94))
- **markdown:** Render tables and follow links in the editor ([#424](https://github.com/codersauce/red/issues/424)) ([6847f7f](https://github.com/codersauce/red/commit/6847f7f44642ae8024eb625a8ab07dabc43597fe))

### Bug Fixes

- **explore:** Call a called method a call, not a field ([9c0ca5e](https://github.com/codersauce/red/commit/9c0ca5e410bbf01761d5f868fe09561510b52ec9))
- **ci:** Build Intel macOS artifacts on Intel runners ([#428](https://github.com/codersauce/red/issues/428)) ([07c48a2](https://github.com/codersauce/red/commit/07c48a2455bbe2bbc844e3e9914569b7fadeb3c6))
- **deps:** Update audited dependencies to patched releases ([#427](https://github.com/codersauce/red/issues/427)) ([66a2069](https://github.com/codersauce/red/commit/66a20690209a082bb2087d04a0c694a40e92f836))
- **markdown:** Reuse grapheme counts in table layout ([d4abb9d](https://github.com/codersauce/red/commit/d4abb9da9f2706d17866326aa9ffb19e1ecdc081))
- **editor:** Keep lsp failures from aborting editing ([#423](https://github.com/codersauce/red/issues/423)) ([a65b280](https://github.com/codersauce/red/commit/a65b28078c85ae1c87d6526c01234eded68f881b))

### Documentation

- Prepare the v0.11.0 release around Markdown and Code explore ([#433](https://github.com/codersauce/red/issues/433)) ([59ebf4b](https://github.com/codersauce/red/commit/59ebf4b37cb7028adfa09f2357287ada620061e6))

### Testing

- **lsp:** Wait for server exit before checking failure ([a683307](https://github.com/codersauce/red/commit/a6833074a0def1087e4454102f27089d2b50a19d))

## [0.10.0](https://github.com/codersauce/red/compare/v0.9.1...v0.10.0)

### Features

- **messages:** Keep only actionable issues in the inbox ([#418](https://github.com/codersauce/red/issues/418)) ([7776ac8](https://github.com/codersauce/red/commit/7776ac8d731826e9570de6a64118aa5d1c6febcf))
- **clipboard:** Forward copies through Herdr and SSH ([#417](https://github.com/codersauce/red/issues/417)) ([9166ce8](https://github.com/codersauce/red/commit/9166ce8552e25314d043a399e20e0306c11acca8))
- **agent:** Resume previous conversations ([#414](https://github.com/codersauce/red/issues/414)) ([068407b](https://github.com/codersauce/red/commit/068407bbae64ac1edc0733e3ad375989a35b7c44))
- **learn:** Complete the essentials track ([#413](https://github.com/codersauce/red/issues/413)) ([133069a](https://github.com/codersauce/red/commit/133069acdd0bad5d1e41e911a0c84e44dd4dc23e))
- **agent:** Make the pane fit any terminal and feel friendlier ([9526594](https://github.com/codersauce/red/commit/95265946833a3f56df9f6fc889050c98f3ac9939))
- **agent:** Minimal agent edits, ask before saving unsaved work, readable history ([9290228](https://github.com/codersauce/red/commit/929022808516c21639f471731b7c6910af028361))
- **agent:** Resume conversations on relaunch and ask after a mid-turn crash ([c79009c](https://github.com/codersauce/red/commit/c79009c6620498ec9beba5f8aa144dd622ffb5cc))
- **agent:** Track turn phases, scope terminal events to turns, and surface turn state ([98924ee](https://github.com/codersauce/red/commit/98924eef58208e5cd7a05f60adb7c7f50e10748d))
- **update:** Sign release checksums and install updates automatically ([7737f04](https://github.com/codersauce/red/commit/7737f0429387683b175074ba66e222da2d5baae4))

### Bug Fixes

- **agent:** Make the session picker fast and readable ([#420](https://github.com/codersauce/red/issues/420)) ([aa02c9f](https://github.com/codersauce/red/commit/aa02c9fe379c3f9cf910e033fd633feac8ec0320))
- **agent:** Read long Codex sessions in pages ([#416](https://github.com/codersauce/red/issues/416)) ([ba90111](https://github.com/codersauce/red/commit/ba901118bb7eead7a0363ecf1f21adfd665a7872))
- **editor:** Keep native file watching off the UI thread ([#419](https://github.com/codersauce/red/issues/419)) ([4b3a16f](https://github.com/codersauce/red/commit/4b3a16f76ea914b6fa5cf42529d1efea7098b324))
- **editor:** Preserve viewport during non-wrapped screen-line motion ([#415](https://github.com/codersauce/red/issues/415)) ([9f88d50](https://github.com/codersauce/red/commit/9f88d50cff75a8872beca2020f7c5befc1bbf448))
- **agent:** Read the saved conversation again after claiming it ([00a0e1b](https://github.com/codersauce/red/commit/00a0e1b2b38d8a95866d23a87ea5cca60c46c0e9))
- **editor:** Keep execute's future small enough for nested dot-repeat ([bbf0722](https://github.com/codersauce/red/commit/bbf0722d9db80c0564638e353ed6ba8c4e426345))
- **editor:** Write :x and :exit to a given filename ([d6f5242](https://github.com/codersauce/red/commit/d6f5242f0f87c2b411d1e824235e86c638c3fa60))
- **editor:** Make :wqa! and :xa! force their writes ([95b20f3](https://github.com/codersauce/red/commit/95b20f3f51cbc0b948dbcdb247d48e2e3661d256))
- **agent:** Keep held follow-ups dimmed after Clear ([250a760](https://github.com/codersauce/red/commit/250a76049c6ad7527a35c6fd68a1d5405de13a3f))
- **agent:** Tie the diagnostics shortcut to the server instance; dim queued cards in every format ([2e20393](https://github.com/codersauce/red/commit/2e2039384319e238cdc91d2c5657de282c6773f3))
- **agent:** Stamp only accepted diagnostics, compare versions per server, skip queued cards in turn actions ([d474be9](https://github.com/codersauce/red/commit/d474be9497782c2f3a92e05f1b4e6eca9051e042))
- **agent:** Queue later startup messages, label stale versions, keep zoomed compact panes in view ([5f6dec2](https://github.com/codersauce/red/commit/5f6dec292badac1e1a9b9b34678c0b4c5feb5878))
- **agent:** Address review of the responsive pane and quit commands ([15167fc](https://github.com/codersauce/red/commit/15167fc981e9e5708fedec00acb7930300075261))
- **history:** Show the omitted-lines note without toggling metadata ([5e53ce6](https://github.com/codersauce/red/commit/5e53ce6d0acfb8c2cb4fb0b8d5c0e5ca8a77894c))
- **agent:** Apply the user's answer to the held edit even after a save ([9fab75f](https://github.com/codersauce/red/commit/9fab75f63eb4067c2b33c0d6bc0b74bba1d03f1e))
- **history:** Keep unscoped entries lean and fallback hunks in order ([505f0ca](https://github.com/codersauce/red/commit/505f0ca22a9e6566127ecb2b4cf9376fd20c4133))
- **history:** Trim only workspace-scoped EditHistory results ([7298366](https://github.com/codersauce/red/commit/7298366e7ee66207d736de2af656a0e4716058f4))
- **history:** Keep unscoped EditHistory complete and in node order ([9c5d065](https://github.com/codersauce/red/commit/9c5d065582b218eb9e424d924ad6ce1ca3727b5e))
- **agent:** Report the real outcome of a held edit and clip preview lines ([fb458c5](https://github.com/codersauce/red/commit/fb458c567671bed4e74b8ece4cf4cae35d8552d4))
- **history:** Follow every selection change and bound workspace payloads ([928de2e](https://github.com/codersauce/red/commit/928de2e48353d38e3b190d19569ab7dc224fd386))
- **history:** Report full diff length and note omitted preview lines ([d925053](https://github.com/codersauce/red/commit/d925053b89e7a4085055b72d0c07ae04f9c867fc))
- **agent:** Address review of the edit UX changes ([320f08f](https://github.com/codersauce/red/commit/320f08f74a7aef4629ce0906e729777110221b39))
- **history:** Keep the revert conflict wording selective-revert callers match ([c4288c4](https://github.com/codersauce/red/commit/c4288c41881dcd843bd21417019ed28e64c09f75))
- **agent:** Restore saved annotations and keep the archived hint ([8b974fa](https://github.com/codersauce/red/commit/8b974fab34144ab8ab71163d15b5404a1aa88f86))
- **agent:** Offer Retry and Continue after a turn fails on its own ([42bd6e3](https://github.com/codersauce/red/commit/42bd6e33ba51e2ddd70e0970d3c0305f472fb909))
- **agent:** Keep unclaimable records and retire workspaces cleanly ([fb32c0e](https://github.com/codersauce/red/commit/fb32c0ee8f39c0a4102aa3a76fc9ff8a234d0fd2))
- **agent:** Fail closed on claim errors and archive incompatible conversations ([61b9c3f](https://github.com/codersauce/red/commit/61b9c3fd0d1f467951e1cce1c8515aa1300b3ede))
- **agent:** Never let two editors drive or save one conversation ([0d62995](https://github.com/codersauce/red/commit/0d62995eb950bce59caf548794c27160e2d1c0ae))
- **agent:** Drop the forgotten record when a new thread is still empty ([c370470](https://github.com/codersauce/red/commit/c3704702a2631e2eb0e58b57d62fa357a7c89aae))
- **agent:** Reconcile relaunched transcripts and make owner claims atomic ([74d8b39](https://github.com/codersauce/red/commit/74d8b39dd9b112a8f1ff6d997845703a7fa21d6d))
- **agent:** Address review of conversation continuity ([da61805](https://github.com/codersauce/red/commit/da6180585f51c6f1d36d7a89f566dd914324e506))
- **agent:** Check conversation-owner liveness on Windows ([2b0d8f7](https://github.com/codersauce/red/commit/2b0d8f7211c31340dc229de1d4ec79daabed8c1c))
- **agent:** Make pair-mode edits work on the first try ([e717f22](https://github.com/codersauce/red/commit/e717f227de98367b667fba7b0e11f1553e309cd5))
- **agent:** Keep pane retries, resets, and recaps consistent ([a142fc6](https://github.com/codersauce/red/commit/a142fc61cc13dfe63381b9a0bd96d2685c95bc0b))
- **agent:** Adopt an already-live restored thread in the pane lifecycle ([1b7560d](https://github.com/codersauce/red/commit/1b7560df3ac49c98c891af74803f8f53dd5f2a02))
- **agent:** Keep the turn running when Codex rejects an interrupt ([e532e29](https://github.com/codersauce/red/commit/e532e291f6bcfd9ad8ae2aed8faa9b6acdc78eb0))
- **agent:** Load unopened files for LSP tools without switching buffers ([f2c23a6](https://github.com/codersauce/red/commit/f2c23a6f50d0eb0fa03ea1dc3daf1c45c799ee57))
- **agent:** Return held prompts to the pane when the app-server stops ([7226222](https://github.com/codersauce/red/commit/7226222c05d14de641a2b5ad018e89510173c666))
- **agent:** Read files without opening or switching buffers ([342cdc3](https://github.com/codersauce/red/commit/342cdc3aec3720adadd3ba8edcae45997ba77e5a))
- **agent:** Keep the thread on cancel and hold prompts until the turn ends ([3673dce](https://github.com/codersauce/red/commit/3673dce9eb1121a3d41c7893b6a06be88887c108))
- **agent:** Refuse protected writes and VCS metadata before touching buffers ([1911122](https://github.com/codersauce/red/commit/19111229e507eb68f153ebd3c9012933f579a128))
- **update:** Handle fallible zip entry names after zip 9 upgrade ([a8ef58a](https://github.com/codersauce/red/commit/a8ef58a6d01030cb571919693fc7b25d3384e7f6))
- **deps:** Bump zip to 9.0.4 for RUSTSEC-2026-0367/0368/0369 ([137c0a6](https://github.com/codersauce/red/commit/137c0a6fc90ade2621e6dfd298297c3007a53d36))
- **messages:** Preserve detail scroll at list boundaries ([58e075e](https://github.com/codersauce/red/commit/58e075ed4bc37192052fa0e63cf4284051b84446))
- **ci:** Integrate rpc startup notification fix ([8a0aad0](https://github.com/codersauce/red/commit/8a0aad0abf43927612683ad8d8cd1bac863063e5))
- **plugins:** Show a starting plugin's refusal immediately ([9fe7cd9](https://github.com/codersauce/red/commit/9fe7cd9046978da581e3549f31f6811f63c85798))
- **messages:** Support mouse selection and scrolling ([613c689](https://github.com/codersauce/red/commit/613c68937f3e455800b28904faa392c85c7610db))

### Performance

- **history:** Find a transaction to revert without cloning the tree ([91ae60f](https://github.com/codersauce/red/commit/91ae60fd5b6529ebccb97485a4608d335f379e5e))
- **history:** Cap workspace history before serializing entries ([dd5a3b4](https://github.com/codersauce/red/commit/dd5a3b4d15231d826a82a8437ab6dbee2a1af27b))

### Documentation

- **plugin-api:** Give edit history its own 0.21.0 change entry ([d363d22](https://github.com/codersauce/red/commit/d363d228f23aa6774843490d2c289dda926113b8))

### Refactoring

- **agent:** Own a workspace conversation by holding an OS lock ([a35a773](https://github.com/codersauce/red/commit/a35a773cfebb497fb55043903aa120e7462b7279))
- **agent:** Render the Agent pane from core lifecycle snapshots ([457c075](https://github.com/codersauce/red/commit/457c075b5a22e0f5c7322e8741297f931e0e0657))
- **agent:** Drive the pane lifecycle from agent events and new host intents ([497a777](https://github.com/codersauce/red/commit/497a77737a122d97c349ba5e7674a6d66da88a6b))
- **agent:** Add a core-owned lifecycle state machine for the Agent pane ([bf6bfc4](https://github.com/codersauce/red/commit/bf6bfc4ca97bb19018deba2bb28067000906e026))

### Testing

- **agent:** Find diagnostics stamps without depending on URI spelling ([6229977](https://github.com/codersauce/red/commit/6229977b4ec167dc3342193e40e6928ab92a31e3))
- **update:** Keep Unix-only fixtures out of Windows test builds ([95ca248](https://github.com/codersauce/red/commit/95ca248294ac36a860209bd221ee56af79f5b4c9))

### Maintenance

- **release:** Write the v0.10.0 release campaign ([#421](https://github.com/codersauce/red/issues/421)) ([50d24ce](https://github.com/codersauce/red/commit/50d24cebaf804dabc92401781f6c7130ea6ce133))

## [0.9.1](https://github.com/codersauce/red/compare/v0.9.0...v0.9.1)

### Features

- **plugins:** Show each plugin's session state and report RPC startup ([#400](https://github.com/codersauce/red/issues/400)) ([e342145](https://github.com/codersauce/red/commit/e3421450450d59d192720f0cbd84bc6706665cf7))
- **cli:** Style utility command output with shared CLI helpers ([ff24a5e](https://github.com/codersauce/red/commit/ff24a5ee3118397df445d650d44a4a435e2866bf))
- **cli:** Style plugin tables with shared ANSI helpers ([ea8eda9](https://github.com/codersauce/red/commit/ea8eda91e136ea1109a13436025ecf2adea0f2eb))

### Bug Fixes

- **husk:** Charge shared arrays and maps once against the plugin heap ([#399](https://github.com/codersauce/red/issues/399)) ([ce2ef65](https://github.com/codersauce/red/commit/ce2ef65c91b8e5f11dc73997b537a731c25c71d3))
- **plugins:** Trim or drop request results too large for a plugin's heap ([#398](https://github.com/codersauce/red/issues/398)) ([b08fdb6](https://github.com/codersauce/red/commit/b08fdb66b5c58ef34a8ee3f339232145f4bd991c))
- **plugins:** Surface quarantined-command explanations from any focus ([8fdd49a](https://github.com/codersauce/red/commit/8fdd49a67d516c986989c06dd3f32ab23f7db9c5))
- **plugins:** Tell the user when a plugin is quarantined ([0991362](https://github.com/codersauce/red/commit/099136257fd0d7cd186cebab5b1bdd0f7150656c))
- **lsp:** Keep large symbol results from exhausting the lsp_symbols heap ([0d5039b](https://github.com/codersauce/red/commit/0d5039bb700abd95be08f936a056add1498fe344))
- **cli:** Measure table cells in terminal display columns ([6d618e6](https://github.com/codersauce/red/commit/6d618e6a27b503744ac24ab1ec9bd9b6c2ca0c9b))
- **cli:** Exit quietly on closed stdout and silence eh_frame linker note ([62248de](https://github.com/codersauce/red/commit/62248deb284aea7880ead0500eb1d2f7bfda0867))
- **cli:** Align plugin catalog and list output into padded columns ([945b0f6](https://github.com/codersauce/red/commit/945b0f63f6ef47e6f24bd7cc2660053d408b4547))
- **completion:** Clear the snapshot when rejecting a stale accept ([795c589](https://github.com/codersauce/red/commit/795c58966cd0c13cb483c608b90d3a0fd93b0998))
- **completion:** Preserve punctuation during deferred resolution ([c0b4bfb](https://github.com/codersauce/red/commit/c0b4bfb03afbbee2d5f1a755e4567fe2f7198916))

### Documentation

- **plugins:** Add Node.js JSON-RPC example and align host API 0.19.0 ([ef37e0e](https://github.com/codersauce/red/commit/ef37e0e5a4828c357d58a06368318e97a0d13a90))

### Testing

- **update:** Retry lock reacquisition after releasing the session lock ([43a98f8](https://github.com/codersauce/red/commit/43a98f818360bc4183f584bedf420b11505d04a7))

## [0.9.0](https://github.com/codersauce/red/compare/v0.8.2...v0.9.0)

### Features

- **lsp:** Support multiple servers per document ([#383](https://github.com/codersauce/red/issues/383)) ([bf2c203](https://github.com/codersauce/red/commit/bf2c2039db6fb36b8a011cd72546d321ac28a6c9))
- **plugins:** Add rpc message feedback ([4e49009](https://github.com/codersauce/red/commit/4e49009485894b2f1e5036852523ca4a15bf1d2d))
- **plugins:** Refine json workbench panels ([c9bde98](https://github.com/codersauce/red/commit/c9bde98f9ee56c3fdd7bc42a28865b47270d4b3d))
- **plugins:** Validate json workbench distribution ([8cb693d](https://github.com/codersauce/red/commit/8cb693ddefd9ee79a0970327d4e0faa65bba4165))
- **plugins:** Explore rpc json results ([d1f0246](https://github.com/codersauce/red/commit/d1f02464ecca8dbc1824f259c3640b1329b1d3d2))
- **plugins:** Add rpc panel actions ([811fdbf](https://github.com/codersauce/red/commit/811fdbfcc90bd8cac53c1c003cb0e6222177c19d))
- **plugins:** Support inactive rpc document edits ([6393fbb](https://github.com/codersauce/red/commit/6393fbbb7494acbea822250dd84dbf46aff19054))
- **plugins:** Add rpc selection context ([720dfb0](https://github.com/codersauce/red/commit/720dfb00148995eec79158c64fe279ce1ecb1ee7))
- **plugins:** Add live rpc document previews ([cadd845](https://github.com/codersauce/red/commit/cadd84565b7fbecf30e43c09078dcbbdc6153483))
- **plugins:** Add editable RPC documents ([dd227a2](https://github.com/codersauce/red/commit/dd227a2eab9e265bfe9760b217032b9b532b7e34))
- **plugins:** Add reusable JSON queries ([e530906](https://github.com/codersauce/red/commit/e530906ede9038570615a85861149622271b601e))
- **plugins:** Add JSON workbench example ([8243d16](https://github.com/codersauce/red/commit/8243d1642a49d2cc4534bb72abf7b5001ed22949))
- **plugins:** Add rpc pickers ([c5976c1](https://github.com/codersauce/red/commit/c5976c11c17ba72677f31858d74a623745749f39))
- **plugins:** Install rpc release artifacts ([0930c35](https://github.com/codersauce/red/commit/0930c35cf1a590eb1f0b2d2b5a00bd6030b2a327))
- **plugins:** Add rpc config and storage ([efb3ec2](https://github.com/codersauce/red/commit/efb3ec2f75c7fa07db4937e99baed61ab8df3eca))
- **plugins:** Restrict rpc child environments ([ab2f2c3](https://github.com/codersauce/red/commit/ab2f2c32a244bda6dec3974b6ffbb07290773482))
- **plugins:** Keep rpc lifecycle work responsive ([6a45053](https://github.com/codersauce/red/commit/6a4505393bd0df3c609d8482125e1eb04a4c2d59))
- **plugins:** Keep input responsive during rpc commands ([4b14665](https://github.com/codersauce/red/commit/4b14665b53e78020fb861499cc088e123bc47cc6))
- **plugins:** Add stable rpc document targeting ([cfad830](https://github.com/codersauce/red/commit/cfad83019962c13d92a3eef00bee744ef92b63a6))
- **plugins:** Add RPC statusline contributions ([a806156](https://github.com/codersauce/red/commit/a80615699ab5fa908f95f7c0f4eb8321d5af047f))
- **plugins:** Add RPC text panels ([32d4e10](https://github.com/codersauce/red/commit/32d4e106034ec47ac381db5d8972d786894c35ef))
- **plugins:** Deliver RPC editor events ([cbaeca2](https://github.com/codersauce/red/commit/cbaeca2e6787485adbbeda8190fb486c61deae1a))
- **plugins:** Add RPC document transactions ([ff464a5](https://github.com/codersauce/red/commit/ff464a5d0b403dae9078575d9c287f6679895b28))
- **plugins:** Add RPC document snapshots ([873705f](https://github.com/codersauce/red/commit/873705febd989b94d4070bcc587f81980abbbe86))
- **plugins:** Activate JSON-RPC commands ([4dffa35](https://github.com/codersauce/red/commit/4dffa35dd58014c55daad30280c10962e5eb47af))
- **plugins:** Add JSON-RPC process transport ([4d8114b](https://github.com/codersauce/red/commit/4d8114bb01fe1a3f97b3df191f3c7e71c76aae9d))
- **plugins:** Define JSON-RPC package contract ([f377d57](https://github.com/codersauce/red/commit/f377d57a457a128797f232c00826fe7b2233332a))

### Bug Fixes

- **plugins:** Keep oversized rpc responses recoverable ([3a79a94](https://github.com/codersauce/red/commit/3a79a947a5e266d0f5587b56ea8a7cdc1ad6e40c))
- **plugins:** Handle interleaved messages in rpc example ([32a6f41](https://github.com/codersauce/red/commit/32a6f410e5ae2035bf4a4db57119b3d57cb1c3e0))
- **plugins:** Enforce edit bounds and Husk command precedence ([bb87e7f](https://github.com/codersauce/red/commit/bb87e7f4f82c7ec5a99c205a64135e25b31a0117))

### Documentation

- **plugins:** Plan json workbench ux ([ae8a4d4](https://github.com/codersauce/red/commit/ae8a4d4926e865f4b93b049003df11054fface14))

### Testing

- **plugins:** Await complete panel events ([5d56a5b](https://github.com/codersauce/red/commit/5d56a5b4c0a63265ee13b06fa049a222b631d205))
- **plugins:** Accept native jq newlines ([17472d4](https://github.com/codersauce/red/commit/17472d4779ad3ee236de0158b005692eade043d2))
- **plugins:** Stabilize json workbench explorer ([ccbc487](https://github.com/codersauce/red/commit/ccbc48762b2b57d48a18fd678e43d95760b9d8fc))
- **plugins:** Stabilize rpc ci ([0eaf788](https://github.com/codersauce/red/commit/0eaf78892b93f43e111c54f1055f407ca34998e5))
- **plugins:** Stabilize rpc ci ([bf26279](https://github.com/codersauce/red/commit/bf2627991fcbf025e966c046f0606ba9e1fca036))
- **plugins:** Use a native absolute path in RPC package test ([f6a9754](https://github.com/codersauce/red/commit/f6a9754861cbcd4dd6f27277eca5c8e9d8968616))
- **plugins:** Add protocol v1 envelope conformance fixture ([28f2306](https://github.com/codersauce/red/commit/28f2306e2967cfe9d3f53b886dcceb156cfcc976))

### Other

- Record json-rpc plugin boundary ([b71445a](https://github.com/codersauce/red/commit/b71445a8b813a0710c66822e9aa61e4f6f0ba7cc))
- Record v0.8.2 website closeout ([26a6d98](https://github.com/codersauce/red/commit/26a6d98b11dd26f041916477ab1a049d457324c0))

## [0.8.2](https://github.com/codersauce/red/compare/v0.8.1...v0.8.2)

### Features

- **update:** Add standalone updater ([f54a452](https://github.com/codersauce/red/commit/f54a4521ba5478e92f4176f67ac2326d88022f6c))

### Testing

- **installer:** Avoid parsing lock inode ([4af1613](https://github.com/codersauce/red/commit/4af1613ee54dfcdcf24fea8afd04caa4bdfc0c51))

### Other

- Tighten website release verification ([3dae522](https://github.com/codersauce/red/commit/3dae522b965e9ed95bf556d1657e5a296e6398e7))
- Clarify website deploy access mode ([eb683b5](https://github.com/codersauce/red/commit/eb683b550a10116ecbe69a6bb405f2886ad7fc9e))
- Document git workspace architecture ([d503788](https://github.com/codersauce/red/commit/d503788870b4b696bbd3cfb74c2d137bfd3e6bb7))
- Add release and configuration hubs ([f51cc0b](https://github.com/codersauce/red/commit/f51cc0b5e0ea3cde64f2e1392c28523d58ecb6ef))
- Clarify website deployment authority ([cfa8091](https://github.com/codersauce/red/commit/cfa80919fa27a045cc15ad84aa68b0fd15674323))

## [0.8.1](https://github.com/codersauce/red/compare/v0.8.0...v0.8.1)

### Features

- **picker:** Add preview toggle shortcuts ([fec58b2](https://github.com/codersauce/red/commit/fec58b2ca63cd80fd1c2f3b9ca188bf8852728f6))

### Bug Fixes

- **picker:** Keep preview action activatable from help ([1247ef9](https://github.com/codersauce/red/commit/1247ef9a7d580fcaf04b4edfacd6b02cacc75dfb))
- **security:** Upgrade wasmtime ([22b909c](https://github.com/codersauce/red/commit/22b909c13d2b14e9cf93eafe95d0305373d1d4a9))
- **ci:** Support clippy 1.99 ([40bc9fb](https://github.com/codersauce/red/commit/40bc9fb91c0720f6d36d5de0b3570f153648f145))
- **editor:** Quit after pending format save ([cfe1fe5](https://github.com/codersauce/red/commit/cfe1fe57102920303160bd24cbe798cc114864e0))

### Testing

- **editor:** Cover edits during deferred quit ([bd74d6a](https://github.com/codersauce/red/commit/bd74d6a1c0d745eddb60f6bcf7c5089830cf43c5))

### Other

- Clarify release website closeout ([2c824c0](https://github.com/codersauce/red/commit/2c824c027d277abf4e59e59f537cd79d3826adbe))
- Improve validation and decision routing ([9974376](https://github.com/codersauce/red/commit/9974376b488f6f7421b3fb7e1c091e4171425aa0))
- Expand lsp capability gaps ([26b786e](https://github.com/codersauce/red/commit/26b786e8ee22f28a46b2407ee2ba237bf29c317d))
- Improve language-pack and site guidance ([2d63515](https://github.com/codersauce/red/commit/2d63515be38c450fd3596aa9cd58860435edcd15))
- Record v0.8.0 site waypoint ([a17c471](https://github.com/codersauce/red/commit/a17c4714cff5dcfb2698a293865d10b5ef36b93a))
- Clarify lsp and command graph ([5b52f5e](https://github.com/codersauce/red/commit/5b52f5e253a1b2ce2d06066d6fd621097fddb36f))
- Record LSP capability gaps ([670d377](https://github.com/codersauce/red/commit/670d3776f691d8e7ae730da06e6e981a227b8462))
- Remove stale red version guidance ([1818b1a](https://github.com/codersauce/red/commit/1818b1a1aa858432a5b8445d1d62dbfca0dbbdec))
- Clarify Sites source branch deployment ([062080e](https://github.com/codersauce/red/commit/062080e18989472ef37e1ea548846744a22832ab))
- Add language pack topic ([ed89e23](https://github.com/codersauce/red/commit/ed89e23973e449356c5ad1ec73afa21634201256))
- Add website release audit gate ([117f214](https://github.com/codersauce/red/commit/117f214cd11c11cdf4922ad99f1738cbc0b6d88d))
- Improve architecture safety routing ([5c8a891](https://github.com/codersauce/red/commit/5c8a891db9e1b46dc0e3038c4bc39010c14a43ad))
- Record directory buffer behavior ([d4a5d55](https://github.com/codersauce/red/commit/d4a5d55c5f63a40521f58e9f579de4df2531e5b5))

## [0.8.0](https://github.com/codersauce/red/compare/v0.7.0...v0.8.0)

### Features

- **buffers:** Browse directories in editor windows ([#370](https://github.com/codersauce/red/issues/370)) ([195efcb](https://github.com/codersauce/red/commit/195efcb94b424adedf8cc8acdf122a653335c5b0))
- **picker:** Support ctrl-n and ctrl-p navigation ([b7d9312](https://github.com/codersauce/red/commit/b7d93120b155895a4a4d1d200a773d95cb3b49d6))
- **lsp:** Support an opt-in rust-glancer configuration ([#364](https://github.com/codersauce/red/issues/364)) ([3fc3548](https://github.com/codersauce/red/commit/3fc3548c0f53fc6599cb3f38e6e2ff4533c38203))
- **editor:** Add neovim-style mouse selection ([#363](https://github.com/codersauce/red/issues/363)) ([9e09527](https://github.com/codersauce/red/commit/9e0952767d35d5b8dddd3fa3bb90087938692c52))
- **syntax:** Detect languages from shebangs ([#360](https://github.com/codersauce/red/issues/360)) ([b17d014](https://github.com/codersauce/red/commit/b17d0146b524193d976121604d025e211bd90efc))

### Bug Fixes

- **deps:** Update rustls past security advisory ([0c88b25](https://github.com/codersauce/red/commit/0c88b257c5399dbba9f665784ec1189db441ac01))
- **editor:** Prevent terminal control injection ([#365](https://github.com/codersauce/red/issues/365)) ([9a0a17b](https://github.com/codersauce/red/commit/9a0a17ba429100c21a7a155d8597942fc11025b7))
- **startup:** Avoid first-launch config warning ([#362](https://github.com/codersauce/red/issues/362)) ([bb9bd41](https://github.com/codersauce/red/commit/bb9bd41a50b6ce11bd81a9dd746b64ba43028c85))
- **session:** Support symlinked config directories ([#361](https://github.com/codersauce/red/issues/361)) ([b57dccf](https://github.com/codersauce/red/commit/b57dccff5936ac62ae90a02195a4fff60cd2f191))

### Documentation

- **editor:** Document wrapped-line navigation recipe ([0a9f01c](https://github.com/codersauce/red/commit/0a9f01cecf783ac998166933623091bf47ca5556))

### Other

- Record website media performance check ([1006712](https://github.com/codersauce/red/commit/10067128a5dcf19beb6f0bb596c8df18ef8cbecd))
- Update website deployment guide ([7768311](https://github.com/codersauce/red/commit/7768311ecc5e71cb4abe468bfd0a6adcb45d64cc))
- Add website operations hub ([a175cd4](https://github.com/codersauce/red/commit/a175cd4d1fd9c0c0e11b2a87558a09a753f1ed6b))
- Record website asset sources ([f40427a](https://github.com/codersauce/red/commit/f40427a37811f3a97ebd3ac0014b1f02b8716216))
- Document public site deployment ([f1ca8e3](https://github.com/codersauce/red/commit/f1ca8e324278abe32875d59d999e6f922e3ee82a))
- Split website refresh guidance ([897d27e](https://github.com/codersauce/red/commit/897d27e9203db1365dcaeb9df88f990e559bf182))
- Clarify release campaign version states ([e056be2](https://github.com/codersauce/red/commit/e056be273b01bfa2337410877c5c1714eb3c7834))
- Improve safety and inline assist navigation ([91bc29a](https://github.com/codersauce/red/commit/91bc29ab7748a94b1377f59847129e96a329404c))
- Link validation guide to rendering safety ([e359bdc](https://github.com/codersauce/red/commit/e359bdca2a90572113aadfcb060e7ac20f1a6645))
- Document terminal interaction smoke validation ([00cb494](https://github.com/codersauce/red/commit/00cb494e0015bc90674b0cf8418668d304497dec))
- Clarify plugin compatibility routing ([2eca5ce](https://github.com/codersauce/red/commit/2eca5ce894f07ef1f5bb70690a394e77f279e8ef))
- Connect copilot completion guide ([efa2789](https://github.com/codersauce/red/commit/efa27890869a0b77a6d057bb469d605f32b24fa4))
- Clarify lsp architecture routing ([7eb3ad7](https://github.com/codersauce/red/commit/7eb3ad71a58293ad2987e2431ba8ba17f1c399f6))
- Record website video guidance ([05b4cc7](https://github.com/codersauce/red/commit/05b4cc77553f1eff8e88ac83b90df95f0cb94f1e))
- Update lsp progress and website docs guidance ([607ead1](https://github.com/codersauce/red/commit/607ead179cf0429334ca96dde14e7e98081e7844))
- Document terminal-safe rendering controls ([2ed85f3](https://github.com/codersauce/red/commit/2ed85f3c4db4e3e2248e3b929f365cdade15a1dd))
- Document alternative rust lsp validation ([da05237](https://github.com/codersauce/red/commit/da05237d0013b6ac2ede81c2490df2439fe53a4e))
- Document onboarding preferences ([edd7ca7](https://github.com/codersauce/red/commit/edd7ca76b66909cbf9d979cbad1cb6570084fb32))
- Clarify agent history revert conflicts ([3064274](https://github.com/codersauce/red/commit/306427471d4c988eaa6868ec7b437b598174366f))
- Improve release guide routing ([c87a980](https://github.com/codersauce/red/commit/c87a980cf9a7189fff6198b139844c37ac4f01f6))
- Route release and website work ([ead75e8](https://github.com/codersauce/red/commit/ead75e83cddc02f9755b3680e50bad5dcb96447b))
- Refresh plugin host api version ([d135e01](https://github.com/codersauce/red/commit/d135e01acf6179da31ec8378ea6f6e73f20e756c))
- Document inline assist architecture ([e99fb91](https://github.com/codersauce/red/commit/e99fb910eb406e168b85a2d3fcb4210c736db4bf))
- Clarify plugin host api metadata grounding ([12d9b0c](https://github.com/codersauce/red/commit/12d9b0c4d07086e1afebab23a4db81662203582d))
- Generalize release link guidance ([5071ea0](https://github.com/codersauce/red/commit/5071ea02c311e2bdea55b405ddc09fc52208670b))
- Refresh editor command references ([e539336](https://github.com/codersauce/red/commit/e539336cb670f157e62057945cd46d36859872c5))
- Clarify plugin host api routing ([76f7592](https://github.com/codersauce/red/commit/76f7592a46ba7f27321fc9c98fc40148c7da254e))
- Clarify agent read pagination ([617c8f3](https://github.com/codersauce/red/commit/617c8f30c322ba89654d84df9f190013e97a5950))
- Refresh arborium language-pack decision ([c67e5eb](https://github.com/codersauce/red/commit/c67e5ebeee15405f732a7ad82975c3bf3170094f))
- Add language-pack release guide ([7a9a5ff](https://github.com/codersauce/red/commit/7a9a5ff0ed39e7e2c6184f1fb687b3a365b5fe7d))
- Refresh command and config references ([c99e90f](https://github.com/codersauce/red/commit/c99e90fc3e5269628c404df2f2a7c165cbd28056))
- Refresh cli and performance references ([b8d4d9c](https://github.com/codersauce/red/commit/b8d4d9cd353935bbc5455526b3daa117cc0d6bf4))

## [0.7.0](https://github.com/codersauce/red/compare/v0.6.0...v0.7.0)

### Features

- **release:** Sharpen next release announcements ([#358](https://github.com/codersauce/red/issues/358)) ([b7c49b2](https://github.com/codersauce/red/commit/b7c49b2af3f0edadd3212e2fa2d09d71a38694db))
- **tree:** Move reusable tree rendering into rust ([#357](https://github.com/codersauce/red/issues/357)) ([e6ccc99](https://github.com/codersauce/red/commit/e6ccc991f93dcae0cc2a3142dba0099ceadcda44))
- **release:** Curate cross-channel release campaigns ([#350](https://github.com/codersauce/red/issues/350)) ([afc256a](https://github.com/codersauce/red/commit/afc256a6178c709657ca85ef176fb27dd4319bbd))
- **agent:** Add lsp diagnostics and semantic rename tools ([#345](https://github.com/codersauce/red/issues/345)) ([b9fc1ff](https://github.com/codersauce/red/commit/b9fc1ffb91fe76cd4d66f3579109fa904c538aac))
- **commands:** Add vim-style shell range filters ([#340](https://github.com/codersauce/red/issues/340)) ([7a4b344](https://github.com/codersauce/red/commit/7a4b3448607704b5d5ce5816e4f95536c11ccd32))
- **picker:** Support file line navigation ([#339](https://github.com/codersauce/red/issues/339)) ([9fcf795](https://github.com/codersauce/red/commit/9fcf795854b29312fd12429fa57a1be586cf2c2a))
- **commands:** Add vim-style shell execution ([#338](https://github.com/codersauce/red/issues/338)) ([f5cff19](https://github.com/codersauce/red/commit/f5cff1992c87dd65f230d9f8d4ac39c0565b7899))
- **git:** Browse committed files in dashboard ([#337](https://github.com/codersauce/red/issues/337)) ([4cfc5ba](https://github.com/codersauce/red/commit/4cfc5badffdf672fe0461e8a4cd443707e48b91c))
- **editor:** Format pasted text by default ([#334](https://github.com/codersauce/red/issues/334)) ([73bd541](https://github.com/codersauce/red/commit/73bd541cbc4370fb7bb9a5943218e7133f6893e4))
- **picker:** Add configurable symbol tree guides ([#333](https://github.com/codersauce/red/issues/333)) ([def39e6](https://github.com/codersauce/red/commit/def39e64ba5431866ebb9c0371c5650c8acbf77d))
- **editor:** Detect and resolve external file conflicts ([#330](https://github.com/codersauce/red/issues/330)) ([0c27121](https://github.com/codersauce/red/commit/0c27121ca5702bcf5931ac01948db52fd1c8a999))
- **editor:** Add vim-style multi-cursor editing ([#326](https://github.com/codersauce/red/issues/326)) ([94f71e7](https://github.com/codersauce/red/commit/94f71e7449beb1dac2bb45d3c18ef4d9aae03235))
- **editor:** Warn at bracket navigation boundaries ([#322](https://github.com/codersauce/red/issues/322)) ([b65a427](https://github.com/codersauce/red/commit/b65a427f89bed87356593e3beca0f4a3859ef5c0))
- **editor:** Wrap directional window navigation ([#324](https://github.com/codersauce/red/issues/324)) ([cc7ff18](https://github.com/codersauce/red/commit/cc7ff18e6268f6c69a294cd8495aed9172cd6063))
- **editor:** Support newlines in substitute replacements ([#320](https://github.com/codersauce/red/issues/320)) ([2cf819e](https://github.com/codersauce/red/commit/2cf819eb121157292b4417266ab8f98d4d19fba0))
- **fidget:** Improve progress overlay rendering ([#319](https://github.com/codersauce/red/issues/319)) ([cec6375](https://github.com/codersauce/red/commit/cec6375fa7fbba99ae7a3e39be5ec5c3f71eac82))
- **commands:** Add save-all command ([#317](https://github.com/codersauce/red/issues/317)) ([12fee08](https://github.com/codersauce/red/commit/12fee08e2bf3b6f2fc304bebf2900473586718f0))
- **neotree:** Open file tree from insert mode ([#312](https://github.com/codersauce/red/issues/312)) ([9c461e8](https://github.com/codersauce/red/commit/9c461e85adfff27a599f11765d9a5530ea18012a))
- **commands:** Add bufdo support ([#311](https://github.com/codersauce/red/issues/311)) ([5d1d34a](https://github.com/codersauce/red/commit/5d1d34aa2fd3a34e884eb52aee9b608bbc84be49))
- **editing:** Add Vim-style comment formatting ([#307](https://github.com/codersauce/red/issues/307)) ([68b4a43](https://github.com/codersauce/red/commit/68b4a43095f19cd06e320d3568a78f641bb26abb))
- **lsp:** Improve references loading feedback ([99454cd](https://github.com/codersauce/red/commit/99454cd68e1901e34eead9b3ffe9afe0cc482705))
- **commands:** Add vim-compatible command abbreviations ([#304](https://github.com/codersauce/red/issues/304)) ([d92777c](https://github.com/codersauce/red/commit/d92777c8196fe95117459a5c4ce39a6ada26ed4c))
- **picker:** Modernize buffer navigation ([#302](https://github.com/codersauce/red/issues/302)) ([85d225e](https://github.com/codersauce/red/commit/85d225e3fb24666563bf3d90c723d6b4edef9275))
- **vim:** Add paragraph and sentence motions ([#303](https://github.com/codersauce/red/issues/303)) ([816abab](https://github.com/codersauce/red/commit/816abab28c51bb251d51c87cd19e9b16fe347815))
- **buffers:** Add unnamed buffer creation ([#299](https://github.com/codersauce/red/issues/299)) ([8d86c47](https://github.com/codersauce/red/commit/8d86c47f49e5dcc8aedec7d4b87644b1015d9bc4))
- **lsp:** Cache diagnostics across editor restarts ([#296](https://github.com/codersauce/red/issues/296)) ([e06bf54](https://github.com/codersauce/red/commit/e06bf54ee69b2b88f699629bf8d911b3f3b343b6))
- **lsp:** Apply project-specific rustfmt settings ([#295](https://github.com/codersauce/red/issues/295)) ([83329b6](https://github.com/codersauce/red/commit/83329b6f1d4e40447320f187871c6873e9c3185b))
- **lsp:** Show code action loading picker ([#292](https://github.com/codersauce/red/issues/292)) ([7c9ba3a](https://github.com/codersauce/red/commit/7c9ba3a01ab03ea2e6052435b012fbc19e952ce2))
- **lsp:** Auto-import rust types from completions ([853aa21](https://github.com/codersauce/red/commit/853aa21e93b4ef38b3b8a814064b70d9466c8345))
- **neotree:** Virtualize unbounded file trees ([#289](https://github.com/codersauce/red/issues/289)) ([dbced21](https://github.com/codersauce/red/commit/dbced21f35e6c397904d4ce6b25516644273fd87))
- **agent:** Relax agent guardrails ([#288](https://github.com/codersauce/red/issues/288)) ([7380cba](https://github.com/codersauce/red/commit/7380cba5af5828ffcc387ecd0ab1c4882e910275))
- **agent:** Add composer history search ([#287](https://github.com/codersauce/red/issues/287)) ([54a6253](https://github.com/codersauce/red/commit/54a62539beec4941812ea3128221661500e86495))
- **agent:** Add source annotation walkthroughs ([#282](https://github.com/codersauce/red/issues/282)) ([94c7628](https://github.com/codersauce/red/commit/94c7628ae1119702503abb0039bb4ba83da16dcf))
- **completion:** Add opt-in coordinated suggestions ([#281](https://github.com/codersauce/red/issues/281)) ([9181829](https://github.com/codersauce/red/commit/9181829b3e2837f6e34df3e48b0a21a0b3bb88a9))
- **agent:** Show compact progress and create workspace directories ([#280](https://github.com/codersauce/red/issues/280)) ([ef9fc74](https://github.com/codersauce/red/commit/ef9fc744d2ae3d4c1ea40000de6a85d310cfc2d4))
- **onboarding:** Add interactive first-run tutorial ([#275](https://github.com/codersauce/red/issues/275)) ([b281951](https://github.com/codersauce/red/commit/b2819516eeae05fa5ca5c9caba25ab78779f5b48))
- **agent:** Add model selection to the agent pane ([f9a9801](https://github.com/codersauce/red/commit/f9a98011b5a3d62e58ce318d0af4f1c746b860e6))
- **lsp:** Show signature help while typing ([792522e](https://github.com/codersauce/red/commit/792522e4774ed979ffea7f38b8749df025af3b0c))
- **indent:** Add query-driven language indentation ([d91648e](https://github.com/codersauce/red/commit/d91648e2dfe6e4e5f7412463b1e2ea977795c67f))
- **completion:** Accept selected item with enter ([#263](https://github.com/codersauce/red/issues/263)) ([b66b89b](https://github.com/codersauce/red/commit/b66b89befbe9d42bfa298a69019baac52f418b48))
- **completion:** Add interactive snippet placeholders ([#262](https://github.com/codersauce/red/issues/262)) ([cb95bdb](https://github.com/codersauce/red/commit/cb95bdb44683dc49ecac4a4041c69d109d37b25c))
- **formatting:** Enable format on save by default ([c25254b](https://github.com/codersauce/red/commit/c25254b8f00215e083b1bdefa1d3c062cf85d25f))
- **neotree:** Activate items on double click ([46169f4](https://github.com/codersauce/red/commit/46169f412faa772920e7d0c5920b7c0e2aebc689))

### Bug Fixes

- **statusline:** Preserve styles when sections are hidden ([#356](https://github.com/codersauce/red/issues/356)) ([144da39](https://github.com/codersauce/red/commit/144da391b61468ccaedf51a2b2bb1949750d211d))
- **editor:** Repeat visual indentation by line span ([#355](https://github.com/codersauce/red/issues/355)) ([0c8a8f8](https://github.com/codersauce/red/commit/0c8a8f80a2b4521f3e4b620f8b529e2e1fad36b2))
- **editor:** Seed multi-cursor from visual selection ([#354](https://github.com/codersauce/red/issues/354)) ([f7ea02d](https://github.com/codersauce/red/commit/f7ea02d33835df7829d187d682c72e4da35842ec))
- **git:** Avoid repeated full repository scans ([#353](https://github.com/codersauce/red/issues/353)) ([873bbae](https://github.com/codersauce/red/commit/873bbae1f69d58f4e0516d77f0908e58635101b3))
- **agent:** Stabilize dynamic tool contracts ([#349](https://github.com/codersauce/red/issues/349)) ([3eb36ad](https://github.com/codersauce/red/commit/3eb36ad45a238a8c667e76cf7e071700b6d91a36))
- **neotree:** Keep large workspaces responsive ([#344](https://github.com/codersauce/red/issues/344)) ([5862875](https://github.com/codersauce/red/commit/5862875ed0f391797945e8ffd9f008b73b811a63))
- **editor:** Reindent pasted code without range formatting ([#341](https://github.com/codersauce/red/issues/341)) ([ae9c323](https://github.com/codersauce/red/commit/ae9c3231a03fdcced5a0f8f5ba22a200b9fffa97))
- **editor:** Resolve recovered external-file warnings ([#336](https://github.com/codersauce/red/issues/336)) ([bec67fb](https://github.com/codersauce/red/commit/bec67fb7cbc59b8265947842619057c0bd55a3d0))
- **session:** Scope restore state by workspace ([#335](https://github.com/codersauce/red/issues/335)) ([c821c12](https://github.com/codersauce/red/commit/c821c124a82949ae3c3c5db13e606ee585172a67))
- **picker:** Prioritize distinctive primary labels ([#331](https://github.com/codersauce/red/issues/331)) ([183bf83](https://github.com/codersauce/red/commit/183bf83710383534ba0b163a4649cd553e5b4201))
- **editor:** Prevent overwriting external file changes ([51b1831](https://github.com/codersauce/red/commit/51b18310fc0fb2bdb3ceacbce49a30e91782cfe3))
- **lsp:** Refresh stale auto-import completions ([#329](https://github.com/codersauce/red/issues/329)) ([d1442f5](https://github.com/codersauce/red/commit/d1442f5be9c501c01f303c69c08d3c3c6272c071))
- **neotree:** Restore recursive tree search ([#327](https://github.com/codersauce/red/issues/327)) ([8d09bfd](https://github.com/codersauce/red/commit/8d09bfd3d7b16420d823f5046127376fdf55adc8))
- **editor:** Preserve indent after compound closers ([#328](https://github.com/codersauce/red/issues/328)) ([92a4af9](https://github.com/codersauce/red/commit/92a4af9b4e8f598b372e5137f2744c83db505a66))
- **editor:** Smooth distant cursor reveals ([#325](https://github.com/codersauce/red/issues/325)) ([be96c53](https://github.com/codersauce/red/commit/be96c53bf1506623d71af4ebbe65130ce3995bb7))
- **notifications:** Clarify command and lsp outcomes ([#321](https://github.com/codersauce/red/issues/321)) ([c4c22bc](https://github.com/codersauce/red/commit/c4c22bc22908200901a6ca9bdbf138d9d015ad76))
- **completion:** Select top result after lsp updates ([#314](https://github.com/codersauce/red/issues/314)) ([61107d5](https://github.com/codersauce/red/commit/61107d5ce011a90f6159ea7e01d7a6b94b6632b2))
- **notifications:** Make routine errors non-intrusive ([#318](https://github.com/codersauce/red/issues/318)) ([15bfb36](https://github.com/codersauce/red/commit/15bfb36ff21053f81203dcf8ee083eb440cf8b30))
- **commands:** Allow bufdo to delete buffers ([#316](https://github.com/codersauce/red/issues/316)) ([4dc4054](https://github.com/codersauce/red/commit/4dc4054eec083683335523db791fb1599c868cec))
- **lsp:** Retain diagnostics across code actions ([#315](https://github.com/codersauce/red/issues/315)) ([3ab0632](https://github.com/codersauce/red/commit/3ab0632832ca17fcdc153ede23769431afc9db13))
- **completion:** Rebase refreshed edits from their request ([#313](https://github.com/codersauce/red/issues/313)) ([100ae37](https://github.com/codersauce/red/commit/100ae37904c6a75fb3502d901fc846d0044bcc31))
- **editor:** Refresh plugins after buffer replacement ([#310](https://github.com/codersauce/red/issues/310)) ([61956bc](https://github.com/codersauce/red/commit/61956bc2b455d1da60b4423a9fb30617944546aa))
- **lsp:** Improve workspace symbol filtering ([#306](https://github.com/codersauce/red/issues/306)) ([f4ebad3](https://github.com/codersauce/red/commit/f4ebad351639ce7fab6ed26ea43ca38ec90ebef7))
- **editor:** Preserve navigation jump history ([#305](https://github.com/codersauce/red/issues/305)) ([d778dbe](https://github.com/codersauce/red/commit/d778dbeb79d2523103c71ae0bbe50524fe23b5e6))
- **lsp:** Recover save formatting and inlay hints ([2e7702d](https://github.com/codersauce/red/commit/2e7702dcb097dab03fbb5b480b2831dcd8c02dc7))
- **formatting:** Trim whitespace before format on save ([4b0cd5f](https://github.com/codersauce/red/commit/4b0cd5fc8e707f52aa21059225a4a8057c833c8e))
- **lsp:** Ignore stale inlay hint responses ([4db98ba](https://github.com/codersauce/red/commit/4db98ba5ebdea484c06b7cec3b94c16a39873155))
- **editor:** Reveal wrapped final lines ([#301](https://github.com/codersauce/red/issues/301)) ([c7408b2](https://github.com/codersauce/red/commit/c7408b2a21ee94e800a25a5c90f79000af3364ec))
- **picker:** Prioritize filename matches ([#294](https://github.com/codersauce/red/issues/294)) ([db6c678](https://github.com/codersauce/red/commit/db6c678dc46ef402cc08915ad8c6b3ab9b4d192b))
- **lsp:** Restore work-done progress ([#293](https://github.com/codersauce/red/issues/293)) ([9934a1a](https://github.com/codersauce/red/commit/9934a1a4266a28110be401a026f363496412aed5))
- **diagnostics:** Preserve wrapped source text ([#291](https://github.com/codersauce/red/issues/291)) ([cb99f13](https://github.com/codersauce/red/commit/cb99f139346ec4f73712e943373dc359343c3c40))
- **neotree:** Prevent instruction budget exhaustion in deep workspaces ([ceafbc9](https://github.com/codersauce/red/commit/ceafbc9d668a1c3521de6a4d43bd0655b5e5e48a))
- **lsp:** Refresh and relocate stale diagnostics ([8e81a06](https://github.com/codersauce/red/commit/8e81a06faf81d0ca03eb042e2bc7a6ee8ee451b3))
- **lsp:** Tolerate language server failures ([#286](https://github.com/codersauce/red/issues/286)) ([9dfc862](https://github.com/codersauce/red/commit/9dfc862c85726c1d9d073ae90ee08c81dd0c7899))
- **agent:** Finish interrupted turns promptly ([#285](https://github.com/codersauce/red/issues/285)) ([ed140dd](https://github.com/codersauce/red/commit/ed140dd30ffc6a2dade180001a02d8b2865860c7))
- **agent:** Make transcript links navigable ([#283](https://github.com/codersauce/red/issues/283)) ([fd9b8c6](https://github.com/codersauce/red/commit/fd9b8c69043e61ec1f1fe0417cddcfe479f8f78b))
- **statusline:** Compact displayed file paths ([#284](https://github.com/codersauce/red/issues/284)) ([c7af566](https://github.com/codersauce/red/commit/c7af566882467401ad6d8f976e351df5e758fede))
- **copilot:** Keep autocomplete enabled alongside suggestions ([#279](https://github.com/codersauce/red/issues/279)) ([6d1af35](https://github.com/codersauce/red/commit/6d1af359f8fd96e278088f25a4899f474e26bbd6))
- **editor:** Restore the terminal promptly on quit ([#278](https://github.com/codersauce/red/issues/278)) ([5e39d4b](https://github.com/codersauce/red/commit/5e39d4bd29faf0b7220839e8c8be959c8f5c591d))
- **copilot:** Persist enablement across restarts ([#277](https://github.com/codersauce/red/issues/277)) ([78195ba](https://github.com/codersauce/red/commit/78195ba1dfaea668ba06da3457a3bd36c6db749d))
- **buffers:** Toggle between recently used buffers ([#276](https://github.com/codersauce/red/issues/276)) ([9b7b604](https://github.com/codersauce/red/commit/9b7b60408250e54d92e72854306546ecc7e09565))
- **keymap:** Honor command-mode aliases across navigation contexts ([#274](https://github.com/codersauce/red/issues/274)) ([7a668a4](https://github.com/codersauce/red/commit/7a668a4cd812da88d53049f320e5c8dfcc04a09c))
- **breadcrumbs:** Restore symbol context and abbreviate home paths ([de5420a](https://github.com/codersauce/red/commit/de5420ae63760dcafa119db28e6646b5ef89cc2f))
- **matchit:** Handle rust lifetimes in percent motions ([eb76dc3](https://github.com/codersauce/red/commit/eb76dc314c122455b54321b29fcf9a32fad92254))
- **copilot:** Accept inline suggestions with ctrl-l ([13659cc](https://github.com/codersauce/red/commit/13659cce06bba6f7280413e0b5884c6f0cc4420e))
- **completion:** Preserve snippet navigation with empty popups ([af35b19](https://github.com/codersauce/red/commit/af35b195c35f973bb2fa2b98d854fcdd4b12f6de))
- **clipboard:** Isolate editor tests from system clipboard ([ce86e79](https://github.com/codersauce/red/commit/ce86e796fbf84fe1b09fa279fef3c7557df24a95))
- **picker:** Prioritize exact name matches ([a807fb9](https://github.com/codersauce/red/commit/a807fb98dc68d13330c01694db98af2ddd1eec6a))
- **lsp:** Retry cancelled diagnostics quietly ([d2d9c5c](https://github.com/codersauce/red/commit/d2d9c5cf905439753326f69631c7cbaa9e1d9897))
- **config:** Accept signature help settings ([0e82af1](https://github.com/codersauce/red/commit/0e82af1b8dd2654ed605510a139c9983afb0ba2f))
- **lsp:** Refresh and preserve diagnostics after saving ([c338ed8](https://github.com/codersauce/red/commit/c338ed8b79ba8c45472d1250ca05724bae66dc9f))
- **neotree:** Show symlinks as their targets ([#260](https://github.com/codersauce/red/issues/260)) ([b5add6d](https://github.com/codersauce/red/commit/b5add6db3d1fef430f5a0560c2d1a49daaa0c1e2))
- **editor:** Keep cursor visible on matching brackets ([#259](https://github.com/codersauce/red/issues/259)) ([d80caf9](https://github.com/codersauce/red/commit/d80caf9581e1a54f4673d9fe240b1a386ef0b395))

### Performance

- **picker:** Stream and cache file discovery ([#352](https://github.com/codersauce/red/issues/352)) ([6af198e](https://github.com/codersauce/red/commit/6af198ebb2c294e73564010a7988452ae7dac1cf))
- **editor:** Accelerate large repository interactions ([#332](https://github.com/codersauce/red/issues/332)) ([ae803e0](https://github.com/codersauce/red/commit/ae803e0970dcd47ad76d1e148f813d754fe779b2))
- **runtime:** Accelerate editor and plugin hot paths ([#309](https://github.com/codersauce/red/issues/309)) ([2518f3f](https://github.com/codersauce/red/commit/2518f3fb96c72f47ce4c3c829935f71038e64203))
- **picker:** Accelerate large workspace file searches ([#298](https://github.com/codersauce/red/issues/298)) ([e0b3093](https://github.com/codersauce/red/commit/e0b30930f0173520af896fa261afaec6c039f95d))
- **lsp:** Batch progress updates and coalesce redraws ([#297](https://github.com/codersauce/red/issues/297)) ([f30f0b0](https://github.com/codersauce/red/commit/f30f0b00fba60f8ce241d078b67fd4b962db179c))
- **editor:** Speed up repeated edits ([#267](https://github.com/codersauce/red/issues/267)) ([ac89827](https://github.com/codersauce/red/commit/ac89827e1a87118fe0083a08aec00fcd349c97de))

### Documentation

- **editor:** Clarify agent workflows and upcoming release features ([#351](https://github.com/codersauce/red/issues/351)) ([10210e8](https://github.com/codersauce/red/commit/10210e831d0ef3728b0f3dfa5792e42d03406434))
- **perf:** Record edit replay optimization plan ([122c0b8](https://github.com/codersauce/red/commit/122c0b84996feff7ed1e69e302802d8c956edd1f))

### Testing

- **lsp:** Make diagnostic close fixture portable ([6ae7bf5](https://github.com/codersauce/red/commit/6ae7bf5721f1b148d2f5f2a3dc3690ea2d0ee1df))

### Continuous Integration

- Use smaller macOS test runners ([#343](https://github.com/codersauce/red/issues/343)) ([b232fef](https://github.com/codersauce/red/commit/b232fef10c419158c85662596979f7e669b91c3c))
- Reduce repeated validation spend ([#342](https://github.com/codersauce/red/issues/342)) ([e8472e7](https://github.com/codersauce/red/commit/e8472e7f1436ea6cf1cedc6f8c77ec70bb69f088))

### Maintenance

- **branch:** Sync main before snippet fix publication ([992b69e](https://github.com/codersauce/red/commit/992b69eb1ea26730890f97dd9318f9e1fb6c0f70))

### Other

- Improve graph navigation ([3b6c167](https://github.com/codersauce/red/commit/3b6c167b57a67a7bb6c7f3d040518bd005e32805))
- Document learning tutorial boundary ([e1b0193](https://github.com/codersauce/red/commit/e1b0193c76d07401786ca7a46e4ea32f5078ece1))
- Record visual repeat and picker tab gotchas ([f02bd5f](https://github.com/codersauce/red/commit/f02bd5f687e3ae8e3d4c13e847dd9c84bac05c6c))
- Refresh plugin package guidance ([8fd5b2e](https://github.com/codersauce/red/commit/8fd5b2e6fcbc83cb8a080df1f3ae38db6f35f3ef))
- Document binary skew check ([097d131](https://github.com/codersauce/red/commit/097d131d140a0767f9261fcfc14eabae8603cd06))
- Note website implementation starting point ([41a350c](https://github.com/codersauce/red/commit/41a350c3ab8230ce5d967e217903c6d0e0c56e93))
- Clarify website positioning ([81b27b0](https://github.com/codersauce/red/commit/81b27b02185ab0d11e10e02918f214e53a631f23))
- Tighten agent and plugin wiki graph ([63d56e0](https://github.com/codersauce/red/commit/63d56e07869a757def4cb17cbe805e3fa7d07244))
- Document release campaign workflow ([6a3b58d](https://github.com/codersauce/red/commit/6a3b58deed9bf003380f2cbcf6a304a7e7cd87b6))
- Refresh config and session references ([f82bccb](https://github.com/codersauce/red/commit/f82bccb2556f0cac7ab244f9ce4aa989ff5cdd79))
- Refresh CI validation reference ([4a3a1af](https://github.com/codersauce/red/commit/4a3a1affd22a0902c01e6e4398695688186b9659))
- Refresh validation and config references ([318871b](https://github.com/codersauce/red/commit/318871b701126b904f90b383d4829e195297ecb8))
- Document CI runner selection ([d8cb895](https://github.com/codersauce/red/commit/d8cb8953204c1155d99adb6938b90a22af2a5e09))
- Connect ai completion config reference ([5dae16b](https://github.com/codersauce/red/commit/5dae16baa7e851670e7fc957702486b5085e7ce1))
- Update copilot completion guide ([c632834](https://github.com/codersauce/red/commit/c6328341199d9e6e65e54531b08d7144238d84a8))
- Clarify completion and host api guidance ([7fb8d03](https://github.com/codersauce/red/commit/7fb8d0361b32f07b604d11fedcc5df2354595e15))
- Clarify agent and copilot boundaries ([695dddd](https://github.com/codersauce/red/commit/695ddddf3c642cbd9154d75da36e7c05651480db))
- Update agent tool and validation graph ([70df993](https://github.com/codersauce/red/commit/70df993af33697131c5212b9364132da12252c3c))
- Use worktrunk for features ([c1b4601](https://github.com/codersauce/red/commit/c1b4601a29148c0ed10fb53eea74e5684dbb0cbc))
- Refresh plugin and agent references ([fa487e4](https://github.com/codersauce/red/commit/fa487e4280e611b09ca7d9c65371e20b1d696182))

## [0.6.0](https://github.com/codersauce/red/compare/v0.5.0...v0.6.0)

### Features

- **inline:** Retain contextual assist and reviewable outcomes ([#256](https://github.com/codersauce/red/issues/256)) ([3b1020c](https://github.com/codersauce/red/commit/3b1020c15cff0c59734ebfd0590696dcf91b3071))
- **learn:** Add track-based learning hub ([#255](https://github.com/codersauce/red/issues/255)) ([2c56008](https://github.com/codersauce/red/commit/2c5600881795f628a4679ba5f05dc7cb82255a95))
- **ui:** Add contextual keyboard shortcut explorer ([#254](https://github.com/codersauce/red/issues/254)) ([103759b](https://github.com/codersauce/red/commit/103759b1ba26c9e8164c718b31a7530788519941))
- **copilot:** Improve setup and sign-in flow ([#249](https://github.com/codersauce/red/issues/249)) ([ef36b2b](https://github.com/codersauce/red/commit/ef36b2bac269365fcb83ec00d2b25bd522e9c6cc))
- **notifications:** Distinguish attention from routine feedback ([#252](https://github.com/codersauce/red/issues/252)) ([b833221](https://github.com/codersauce/red/commit/b833221c4546142790701fc05adc1b82a072728e))
- **commands:** Add argument completion ([#250](https://github.com/codersauce/red/issues/250)) ([a2589a6](https://github.com/codersauce/red/commit/a2589a6e30984009ffa671831b25b42e965ea3df))
- **ui:** Support word backspace in dialogs ([#251](https://github.com/codersauce/red/issues/251)) ([963c5a2](https://github.com/codersauce/red/commit/963c5a2cd46bab7a55bda37b2cbc63580fb6e0fc))
- **notifications:** Add bottom-line summary and message history ([#245](https://github.com/codersauce/red/issues/245)) ([5b74520](https://github.com/codersauce/red/commit/5b74520f43ce37d4e04b1229e5aa452240b87586))
- **git:** Improve diff highlighting ([#244](https://github.com/codersauce/red/issues/244)) ([6942906](https://github.com/codersauce/red/commit/694290640e632c87127054d9186d077ce14c7b97))
- **keymap:** Add ctrl-w d side-by-side split alias ([#243](https://github.com/codersauce/red/issues/243)) ([af36bab](https://github.com/codersauce/red/commit/af36babe4b59d871b26552b502958da10f033a48))
- **search:** Add persistent search history ([#242](https://github.com/codersauce/red/issues/242)) ([7e4b3de](https://github.com/codersauce/red/commit/7e4b3ded29173f2b8bdec76f8d4dc7e9b547c6fd))
- **agent:** Improve transcript navigation and prompt actions ([#241](https://github.com/codersauce/red/issues/241)) ([24e60c5](https://github.com/codersauce/red/commit/24e60c51f26937baf462fac173026282371cf1e0))
- **window:** Add reversible pane zoom ([#240](https://github.com/codersauce/red/issues/240)) ([94ca274](https://github.com/codersauce/red/commit/94ca274b272064e07842388f9e0eebc07ca42295))
- **git:** Polish workspace and standardize action strips ([#239](https://github.com/codersauce/red/issues/239)) ([89d061c](https://github.com/codersauce/red/commit/89d061cac9b5ce6aa457e7d0f77809168744a617))
- **composer:** Wrap words with source-backed text layout ([#237](https://github.com/codersauce/red/issues/237)) ([4542a95](https://github.com/codersauce/red/commit/4542a9511380a7e2ce111cbfbf624dad6a4346f3))
- **agent:** Submit composer prompts with enter ([#236](https://github.com/codersauce/red/issues/236)) ([4a208f5](https://github.com/codersauce/red/commit/4a208f5822c8e0247d58d1e512d7ba7cb342c279))
- **inline-assist:** Add source-linked comments and history ([#233](https://github.com/codersauce/red/issues/233)) ([8881e8f](https://github.com/codersauce/red/commit/8881e8fbbdbf32a17d14ff37f75de44cb2ef9c20))
- **ui:** Add vim dialog button navigation ([a822561](https://github.com/codersauce/red/commit/a8225610c3e024352019d3dca52a430855234a27))
- **editor:** Add tree-sitter text objects and motions ([#231](https://github.com/codersauce/red/issues/231)) ([f6bab4e](https://github.com/codersauce/red/commit/f6bab4eaa0eb2588a9de29348155ca84c8c75519))
- **editor:** Support visual command ranges ([#226](https://github.com/codersauce/red/issues/226)) ([3be17ae](https://github.com/codersauce/red/commit/3be17aecfd3648a7d6e4aea307f8b67dd561099a))
- **git:** Report operation progress ([#220](https://github.com/codersauce/red/issues/220)) ([037e461](https://github.com/codersauce/red/commit/037e46106a8618a47bf008ea328a4be8b1439ca3))
- **formatting:** Support language pack formatters ([#222](https://github.com/codersauce/red/issues/222)) ([49d062b](https://github.com/codersauce/red/commit/49d062b7025cb0b8712341a6bd2c6026de0febaf))
- **session:** Restore plugin pane state ([#221](https://github.com/codersauce/red/issues/221)) ([1e308f9](https://github.com/codersauce/red/commit/1e308f92c6642e389bec9984cf211ed3949f6a2a))
- **agent:** Add bounded inline assist ([#216](https://github.com/codersauce/red/issues/216)) ([b08a9e1](https://github.com/codersauce/red/commit/b08a9e1e8af783b06b5b21a0de569c7c1be41331))
- **git:** Confirm pushes with progress ([#218](https://github.com/codersauce/red/issues/218)) ([86f407e](https://github.com/codersauce/red/commit/86f407ed750a041360483e5f7ea035bb93451229))
- **git:** Highlight commit message buffers ([6ed6baa](https://github.com/codersauce/red/commit/6ed6baa0cac8678a36d885d4cc1dfd48b031c81f))
- **git:** Generate commit message drafts with Codex ([96d6e36](https://github.com/codersauce/red/commit/96d6e36f8208e942a68eff3020d388cff61027aa))
- **codex:** Add bounded commit message generation ([cd58292](https://github.com/codersauce/red/commit/cd58292342ce2abbd8c1d1990cffe983cba3860b))
- **agent:** Restore persisted conversations ([#210](https://github.com/codersauce/red/issues/210)) ([f8a8f36](https://github.com/codersauce/red/commit/f8a8f36c1f32e69ce59d7354c9ef1d4adceeb7d2))
- **agent:** Replace proposals with followed live edits ([#207](https://github.com/codersauce/red/issues/207)) ([a380296](https://github.com/codersauce/red/commit/a3802967bf8878b2e5842b7f23225dbeca69d1c1))
- **picker:** Add command area icons ([#206](https://github.com/codersauce/red/issues/206)) ([3ae2688](https://github.com/codersauce/red/commit/3ae2688e8808d1d976c5015c15508013d80f8f12))
- **editor:** Restore and indent visual selections ([#205](https://github.com/codersauce/red/issues/205)) ([aed51c3](https://github.com/codersauce/red/commit/aed51c3b8ad8f5b88c6afbf32ed02b6a3fba77c0))
- **editing:** Reuse vim behavior in plugin textareas ([#204](https://github.com/codersauce/red/issues/204)) ([5a6d245](https://github.com/codersauce/red/commit/5a6d24545b16441945a34307ed2d633f375c8a58))
- **agent:** Overhaul pane interaction and reliability ([#197](https://github.com/codersauce/red/issues/197)) ([8dc919b](https://github.com/codersauce/red/commit/8dc919b985bf223d07cc9cc270d4e0784e44adce))
- **lsp:** Add diagnostic navigation ([#202](https://github.com/codersauce/red/issues/202)) ([a6e9e0e](https://github.com/codersauce/red/commit/a6e9e0e79ed93275b1c3da7000a52415c6cc357e))
- **editor:** Show release notes after version upgrades ([#201](https://github.com/codersauce/red/issues/201)) ([02675ce](https://github.com/codersauce/red/commit/02675ceea4c608398191b8ad2dab36dbef5a4fe6))
- **editor:** Add diagnostic gutter signs ([#191](https://github.com/codersauce/red/issues/191)) ([ff54130](https://github.com/codersauce/red/commit/ff54130f89b3020f65bf84b784d87cc00c0ad400))
- **composer:** Add modal editing to agent pane ([#193](https://github.com/codersauce/red/issues/193)) ([fd09c4a](https://github.com/codersauce/red/commit/fd09c4aaf632de95388975b006d79489cce945e1))
- **lsp:** Add diagnostics picker ([#192](https://github.com/codersauce/red/issues/192)) ([adcb18d](https://github.com/codersauce/red/commit/adcb18dc53154ca2aa2d04624657dc3e77a46955))
- **lsp:** Show line diagnostics popup ([#194](https://github.com/codersauce/red/issues/194)) ([e15dbe5](https://github.com/codersauce/red/commit/e15dbe515e46d977c74513cc0b542c428e197ec4))
- **statusline:** Show LSP diagnostic counts ([#190](https://github.com/codersauce/red/issues/190)) ([e2cb202](https://github.com/codersauce/red/commit/e2cb202dbf2874c94ba6dbc13022c2139f4e4a01))

### Bug Fixes

- **agent:** Focus composer when opening conversation ([#253](https://github.com/codersauce/red/issues/253)) ([02de40e](https://github.com/codersauce/red/commit/02de40e329e88e18c766fd4ad937b396d0d3eb34))
- **editor:** Exit empty command mode on backspace ([#248](https://github.com/codersauce/red/issues/248)) ([d3bdaff](https://github.com/codersauce/red/commit/d3bdafffdf58189d8290778d11fb13de0f9ef164))
- **editor:** Clear dirty state when contents match saved text ([#246](https://github.com/codersauce/red/issues/246)) ([f01ec5e](https://github.com/codersauce/red/commit/f01ec5e7b14c347c287fc7de59c8311d3ae89a78))
- **editor:** Preserve viewport at insertion line ends ([24393f3](https://github.com/codersauce/red/commit/24393f3ac00d399a0151aa4682e70b3ed149d5dc))
- **completion:** Align completion item labels ([9fd1977](https://github.com/codersauce/red/commit/9fd19774634cace8d14895d6f00d17de6ef3697a))
- **completion:** Use icon for text items ([704bf8d](https://github.com/codersauce/red/commit/704bf8d022d263ffda2459109eb4039de7f5002c))
- **editor:** Prevent stale commit buffer cache reuse ([333ce8a](https://github.com/codersauce/red/commit/333ce8ad77d2a08db54ab3ebf66053a87e5de783))
- **editor:** Surface workspace action errors ([765fcc5](https://github.com/codersauce/red/commit/765fcc59a1ce53ac06ffa7e7ca456c6f458782c9))
- **editor:** Match neovim jumplist semantics ([#228](https://github.com/codersauce/red/issues/228)) ([6c6f5d0](https://github.com/codersauce/red/commit/6c6f5d0305401b8deae020d86e23b5c7cf996bcc))
- **agent:** Follow transcript after prompt submission ([#229](https://github.com/codersauce/red/issues/229)) ([d60c949](https://github.com/codersauce/red/commit/d60c949dee3be39e189df4578f2f55b89faed85c))
- **editor:** Reuse buffers for file aliases ([#227](https://github.com/codersauce/red/issues/227)) ([75d55b3](https://github.com/codersauce/red/commit/75d55b37294ca76efc9360bf0fab51369aaf92c7))
- **editor:** Accept command keys as replacements ([#225](https://github.com/codersauce/red/issues/225)) ([5b5e474](https://github.com/codersauce/red/commit/5b5e47457c8fd96627593121889256f58b1ae0ca))
- **editor:** Preserve undo across buffer overrides ([#224](https://github.com/codersauce/red/issues/224)) ([b852ab4](https://github.com/codersauce/red/commit/b852ab44dc05dd05ed72249323c2ad64d86aaf20))
- **plugin:** Remove global test serialization ([fd22348](https://github.com/codersauce/red/commit/fd223483e04cca8c6b996254fb62930426bc93af))
- **ci:** Serialize shared dispatcher tests ([107119a](https://github.com/codersauce/red/commit/107119a1191bf12c28226870d2de14622830c713))
- **ci:** Serialize Codex mock processes ([62b2212](https://github.com/codersauce/red/commit/62b221299162a72f59bfa2fc93c78043e09b98d0))
- **session:** Restore clean workspaces on restart ([#219](https://github.com/codersauce/red/issues/219)) ([6afc3e5](https://github.com/codersauce/red/commit/6afc3e5a0a7dda90e7a91b835576eb5e01e820db))
- **git:** Report commit outcomes ([0de6903](https://github.com/codersauce/red/commit/0de690368d95f10aefa504392948f09dd8bbdf0b))
- **git:** Make dashboard staging reliable ([a837109](https://github.com/codersauce/red/commit/a837109c1b749224bd823b24c35edfc3f06311c8))
- **agent:** Separate submitted prompts from busy status ([#208](https://github.com/codersauce/red/issues/208)) ([7bb2a1e](https://github.com/codersauce/red/commit/7bb2a1e4a117d8375a57a963ddb036bc1dd58d40))
- **agent:** Focus composer on first toggle ([#209](https://github.com/codersauce/red/issues/209)) ([81a8626](https://github.com/codersauce/red/commit/81a862675c92a831ea6a85e29394cdbbc6fc31da))
- **editor:** Refresh visual block edits ([#203](https://github.com/codersauce/red/issues/203)) ([872775d](https://github.com/codersauce/red/commit/872775deb13f3f8d07b2c8deba951a17aa105f0f))
- **neotree:** Highlight newly created files ([#195](https://github.com/codersauce/red/issues/195)) ([be089bb](https://github.com/codersauce/red/commit/be089bb19f62b8bc99aafd360dc9e0c82a90f730))

### Performance

- **editor:** Improve terminal resize rendering ([#247](https://github.com/codersauce/red/issues/247)) ([1042586](https://github.com/codersauce/red/commit/1042586a301b97d29814768b199d9d1c3f89fffe))
- **editor:** Coalesce keyboard navigation frames ([#238](https://github.com/codersauce/red/issues/238)) ([fd3a298](https://github.com/codersauce/red/commit/fd3a298498e1912526f935a2c8c952e2f3659e4f))
- **editor:** Coalesce scrolling and reuse unchanged surfaces ([#234](https://github.com/codersauce/red/issues/234)) ([bd15fea](https://github.com/codersauce/red/commit/bd15feac54a1517648db00b7ed9ea776a84d9bd4))
- **ci:** Speed up test and validation workflows ([#232](https://github.com/codersauce/red/issues/232)) ([0477a6e](https://github.com/codersauce/red/commit/0477a6eba85043a2d3e7c923ba403747e9ea5ad9))

### Testing

- **whats-new:** Use stable release notes fixtures ([06e95db](https://github.com/codersauce/red/commit/06e95dbfe7d94e7ae84b6448a24d68428a82d6bc))

### Continuous Integration

- Streamline pull request validation ([#223](https://github.com/codersauce/red/issues/223)) ([661032f](https://github.com/codersauce/red/commit/661032f505b641209d6b414a1b3af4f02b31a62c))
- **release:** Generate contributor-friendly release notes ([#217](https://github.com/codersauce/red/issues/217)) ([80bfcd2](https://github.com/codersauce/red/commit/80bfcd2008def5e98b10dd1b00efbd82b5498854))

### Other

- Clarify editor syntax routing ([01e7cec](https://github.com/codersauce/red/commit/01e7cec23dbbaeb1fd9a40ba1ee6ad864365f703))
- Document completion and dialog UI invariants ([6ff19cf](https://github.com/codersauce/red/commit/6ff19cf2b67c2854e2ccd7c8b1025f5fcb75f418))
- Capture editor UI and syntax constraints ([617e7a2](https://github.com/codersauce/red/commit/617e7a2d457e22065985a224d64cfafb35056873))
- Document pane restore and jumplist semantics ([7c35e98](https://github.com/codersauce/red/commit/7c35e9819a30bd7cc1f249b2c821313e084ba180))
- Document host api and release notes updates ([b8d7590](https://github.com/codersauce/red/commit/b8d759092c2b1f5f4c09248e09753a20a33b7062))
- Update agent edit model ([83228b0](https://github.com/codersauce/red/commit/83228b0fc9b49050cca734378b8248a9308697a5))
- Refresh agent and config references ([3eb82a9](https://github.com/codersauce/red/commit/3eb82a97e6c69c8390ed089b2327b6c74fb2a785))
- Document visual selection recovery ([eca0ad3](https://github.com/codersauce/red/commit/eca0ad394d92af5c00905a3d329125197269820c))
- Document diagnostics ui ([f59c82a](https://github.com/codersauce/red/commit/f59c82ac7a234acb6ea333588a74e67ece8c8e88))
- Add concepts hub ([fe1b59a](https://github.com/codersauce/red/commit/fe1b59a27a0ae707e45236fd35a66eb6c83167a2))
- Update release guide checks ([b2dcaa6](https://github.com/codersauce/red/commit/b2dcaa61e2eef04dd416ae3d5eb25d2471189b35))

## [0.5.0](https://github.com/codersauce/red/compare/v0.4.0...v0.5.0)

### Features

- **completion:** Add compact async completion menu ([#188](https://github.com/codersauce/red/issues/188)) ([21d16ba](https://github.com/codersauce/red/commit/21d16ba889cc44b97d3ba9ca41412fc280f03c60))
- **editor:** Add language-aware autoindent ([#184](https://github.com/codersauce/red/issues/184)) ([e72f7d2](https://github.com/codersauce/red/commit/e72f7d2db37d75fd564bc4d52c02edc458139afc))
- **completion:** Add buffer and automatic suggestions ([f987558](https://github.com/codersauce/red/commit/f987558706604314ab2f8ba9ce4be229bf77b67e))

### Bug Fixes

- **completion:** Exit insert mode on escape ([#187](https://github.com/codersauce/red/issues/187)) ([e10465a](https://github.com/codersauce/red/commit/e10465ae1b6ca40688b0858e31df5bac21ccf0f7))
- **completion:** Keep autocomplete valid while typing ([#186](https://github.com/codersauce/red/issues/186)) ([9d89583](https://github.com/codersauce/red/commit/9d89583e69afcb34810c9418725d1c926b3d295b))
- **completion:** Filter by existing identifier prefix ([1a15171](https://github.com/codersauce/red/commit/1a151719a82630600bbb28423970821345ca833e))
- **completion:** Insert newline when no matches remain ([#182](https://github.com/codersauce/red/issues/182)) ([b2cabfe](https://github.com/codersauce/red/commit/b2cabfe5e1bee01f6893604d724ba95a11b974cb))
- **editor:** Refresh cursor after inserting tab ([7fa7fcd](https://github.com/codersauce/red/commit/7fa7fcda312849b3d4c3a63a028a25436135fca7))

### Refactoring

- **languages:** Move Python support to official pack ([#185](https://github.com/codersauce/red/issues/185)) ([a152c33](https://github.com/codersauce/red/commit/a152c33db75472b6c63ddb6a6a379cee63c8b1e5))

### Continuous Integration

- **windows:** Pin ripgrep release archive ([96795fe](https://github.com/codersauce/red/commit/96795fe0e63f2582e51294578e010ff1b224d591))
- **windows:** Retry ripgrep installation ([11912e0](https://github.com/codersauce/red/commit/11912e060c47b64e0cf6d337d503e2c8d445ec9e))

### Other

- Update completion and CI validation ([59334f2](https://github.com/codersauce/red/commit/59334f2f59b57ea5693a0b74cea1eebb17c93824))
- Improve guide and cli navigation ([e2f2371](https://github.com/codersauce/red/commit/e2f2371110bf0da0d5327322778077b16d04bead))
- Improve wiki navigation and stale claims ([334c507](https://github.com/codersauce/red/commit/334c507bf3fefa2d2f06b97a79665c2b37615ef0))
- Refresh plugin api and graph links ([04b7e79](https://github.com/codersauce/red/commit/04b7e796a8515a4d84d60964b3216b95642de691))
- Document statusline defaults ([b080dbd](https://github.com/codersauce/red/commit/b080dbd5d470bf9358eb5c67b772668f8fafd32c))

## [0.4.0](https://github.com/codersauce/red/compare/v0.3.0...v0.4.0)

### Features

- **keymap:** Add statusline and plugin shortcuts ([a1fb15c](https://github.com/codersauce/red/commit/a1fb15c815ef472049e6bb385a2edb11877d6657))
- **statusline:** Add configurable layout and field catalog ([#178](https://github.com/codersauce/red/issues/178)) ([bf6f82f](https://github.com/codersauce/red/commit/bf6f82fea09617769830c43d56ca2fa63025a59b))
- **editor:** Refresh splash screen copy ([dd3b1e4](https://github.com/codersauce/red/commit/dd3b1e4f19e210083b796b50bc33fe2eb90edc3e))
- **languages:** Support static injections and incremental validation ([049cf21](https://github.com/codersauce/red/commit/049cf212c4235c860b7affec78386529420fb8d2))
- **languages:** Redesign language pack manager ([#175](https://github.com/codersauce/red/issues/175)) ([b1baf5e](https://github.com/codersauce/red/commit/b1baf5e10bb010edb7425ce808329facba27d365))
- **languages:** Add curated pack catalog ([#174](https://github.com/codersauce/red/issues/174)) ([6a40f85](https://github.com/codersauce/red/commit/6a40f8595849cae859e55a19cfeff643745df87c))
- **languages:** Identify standalone language packages ([e9cd71f](https://github.com/codersauce/red/commit/e9cd71f26401b959c4cfdbff53e60d1aa1fe291d))
- **languages:** Support extensible syntax and language servers ([3e66142](https://github.com/codersauce/red/commit/3e66142c09921164161e3388f75323559539878c))
- **editor:** Match Neovim line number behavior ([#172](https://github.com/codersauce/red/issues/172)) ([37e0e40](https://github.com/codersauce/red/commit/37e0e409d486cb23dd3caef74f3d38be71515b5c))
- **editor:** Add relative line numbers ([#171](https://github.com/codersauce/red/issues/171)) ([1d3637d](https://github.com/codersauce/red/commit/1d3637d69e79575fbacbac6c66682bebccba23c5))
- **plugins:** Decode host payloads into native husk types ([dd05341](https://github.com/codersauce/red/commit/dd05341dc3b3fae758d82ae027a4ac88b1df3903))
- **plugins:** Complete declarative plugin authoring ([e614f8d](https://github.com/codersauce/red/commit/e614f8d4ea3a61b5f5928927b3a60c55abe5680d))
- **husk:** Add declarative plugin command and event attributes ([2eb4630](https://github.com/codersauce/red/commit/2eb4630262aab9fc96411a4ea66ee2f1921ae57f))
- **fish:** Add syntax highlighting and language server support ([#170](https://github.com/codersauce/red/issues/170)) ([4328b5c](https://github.com/codersauce/red/commit/4328b5c73fb2909f0388267205a927da0e0a88e4))

### Bug Fixes

- **editor:** Restore terminal cursor visibility on exit ([56e4862](https://github.com/codersauce/red/commit/56e4862f27e1b14445257bbfd1b6975866d32217))
- **language-packs:** Accept supported host API versions ([#177](https://github.com/codersauce/red/issues/177)) ([9c27f7c](https://github.com/codersauce/red/commit/9c27f7c52be4315e872d88653e5361b0ab89ffd9))
- **editor:** Make global hotkeys work from panels ([#160](https://github.com/codersauce/red/issues/160)) ([931b7a0](https://github.com/codersauce/red/commit/931b7a02f5d864f5631da3cefc77aeacb1248c85))
- **languages:** Harden downloads and make reload rollback safe ([9908565](https://github.com/codersauce/red/commit/9908565f1e42e5d107046c61b05350185411497c))
- **languages:** Make package approval and server reloads robust ([4f20924](https://github.com/codersauce/red/commit/4f20924a9974c08f148e28736bee898c5f64d50b))
- **languages:** Harden grammar trust and route reloads ([267a070](https://github.com/codersauce/red/commit/267a070a4084ea2643904e3ec82240f9b1980f10))
- **languages:** Address trust and reload review feedback ([e273d93](https://github.com/codersauce/red/commit/e273d93a7bcbd7b8dfa9ab92f0a5b0ebf88d46e1))

### Refactoring

- **plugins:** Replace dynamic workspace and progress payloads ([4cc2b2a](https://github.com/codersauce/red/commit/4cc2b2ae04cacdd007d25b8576d693a1a8ffe6ab))
- **plugins:** Migrate bundled plugins to typed state ([895e29c](https://github.com/codersauce/red/commit/895e29c1b1019e1df3d5d8d356c81e2cf0019d21))
- **plugins:** Replace dynamic json with typed models ([7a16ec8](https://github.com/codersauce/red/commit/7a16ec81642ff2a6f4e02119113f48b8a37f03a4))

### Testing

- **editor:** Update global leader expectations ([e7feb7a](https://github.com/codersauce/red/commit/e7feb7aa776b1444bae0756110d1d3cd3c92afd4))
- **editor:** Gate terminal cleanup bytes to Unix ([3952f58](https://github.com/codersauce/red/commit/3952f587ea14cd940e9d70933a93056792b041d8))

### Maintenance

- **repo:** Rename default branch references ([53338f0](https://github.com/codersauce/red/commit/53338f02743f12db3797805af55a7dfac3dfce48))

### Other

- Improve Git commit editor workflow ([#179](https://github.com/codersauce/red/issues/179)) ([8d1342b](https://github.com/codersauce/red/commit/8d1342bcc7f7299fa3be3262a6fd04e53f84fa1d))
- Update main branch release guidance ([e31544e](https://github.com/codersauce/red/commit/e31544e8ed354a73b328ac02ed874b8ea2d2b9f0))
- Document terminal output test portability ([ac17c39](https://github.com/codersauce/red/commit/ac17c391284f969857f420d2c9493e2ff460a573))
- Improve wiki graph navigation ([de2d52d](https://github.com/codersauce/red/commit/de2d52dcd4796788ae840e23c571d97eaf48d7d2))
- Document Rio cursor trail rendering gotcha ([e9d5512](https://github.com/codersauce/red/commit/e9d55120ec7149a0eb0d46afd40311a6452d09af))
- Refresh host api compatibility ([577a01b](https://github.com/codersauce/red/commit/577a01bb4f2fe8d7c096317b1c321941d2f42788))
- Improve wiki graph routing ([06f38ec](https://github.com/codersauce/red/commit/06f38ec5709f25eb0a363423862b43f44d88f4f8))
- Document arborium language-pack source ([9bf51ee](https://github.com/codersauce/red/commit/9bf51eef57ba2850324161ecd8aba142d2bbea97))
- Add agent architecture hub ([f2f4222](https://github.com/codersauce/red/commit/f2f422276fdc6dc0b4aeb30ad1e609dd646d14ea))
- Capture language pack review constraints ([7d9a5dc](https://github.com/codersauce/red/commit/7d9a5dcdacb2f75801c94d88246d457eaf7d21d1))
- Record language pack distribution decision ([a508437](https://github.com/codersauce/red/commit/a5084370e9031aa101dab13c86f72e50eba6ce2f))

## [0.3.0](https://github.com/codersauce/red/compare/v0.2.4...v0.3.0)

### Features

- **languages:** Add curated pack catalog, verified release installs, and manager UI
- **picker:** Highlight file search matches ([96ffa91](https://github.com/codersauce/red/commit/96ffa91082b70ccbddc8c38e3866506fb35c5eec))
- **picker:** Improve file result ranking ([c4856c1](https://github.com/codersauce/red/commit/c4856c15534bb6ced6194d5369cd16b7d16aff43))
- **plugins:** Add external package platform ([cf32ae1](https://github.com/codersauce/red/commit/cf32ae18904a09205ba0f4c4d2a4a1463f1b13fd))
- **window:** Add interactive pane and split resizing ([#161](https://github.com/codersauce/red/issues/161)) ([cf86175](https://github.com/codersauce/red/commit/cf8617503277963ae115b4553e3a5d2916f7b7d3))
- **release:** Announce releases on Discord ([#154](https://github.com/codersauce/red/issues/154)) ([471e930](https://github.com/codersauce/red/commit/471e93005337c4b9d5efd2c054235532e41695cc))
- **window:** Add vim-style directional window moves ([#155](https://github.com/codersauce/red/issues/155)) ([9e6fe19](https://github.com/codersauce/red/commit/9e6fe195b7e13c63b6a5995e057b15888cd7a33d))

### Bug Fixes

- **barbecue:** Retain breadcrumbs during symbol refresh ([fd32186](https://github.com/codersauce/red/commit/fd321864c98f2ee471e98bc35447d1e2c908cc40))
- **editor:** Synchronize cursor transitions ([d5bb6ed](https://github.com/codersauce/red/commit/d5bb6ed277ec3381ece7cf1d7683d89bb4a75fb7))
- **editor:** Sync shift-i cursor position ([95cde5d](https://github.com/codersauce/red/commit/95cde5dbf7ab15313b51724f6a21f79fe3a88327))
- **ci:** Resolve clippy and wasmtime security failures ([9bf6de2](https://github.com/codersauce/red/commit/9bf6de2148de370c8b2a63ec6fbe855e1d85de5c))
- **plugins:** Validate default keymap prefixes ([12ff80b](https://github.com/codersauce/red/commit/12ff80b940dc46f4c209509c08faf5ed381510e0))
- **plugins:** Activate nested Husk packages ([904b293](https://github.com/codersauce/red/commit/904b2930c8a9fe9a917e1deffb1f28a90fe092d8))
- **editor:** Keep insert cursor aligned while typing ([0c36732](https://github.com/codersauce/red/commit/0c36732173052d746b16eea2f24a56a1126d49df))
- **cli:** Open nonexistent files on startup ([523ceda](https://github.com/codersauce/red/commit/523ceda35b0e083b6ab8f1762bbcaadae855e55e))
- **ci:** Support CodeAlmanac link routes ([fd38d07](https://github.com/codersauce/red/commit/fd38d07295fea2a60843edf010eb84bd530ebff7))
- **editor:** Match neovim motions and operators ([#157](https://github.com/codersauce/red/issues/157)) ([781da82](https://github.com/codersauce/red/commit/781da82347df6e12a41e20a96dcb20008963e9c5))
- **release:** Remap generated source paths ([f6077da](https://github.com/codersauce/red/commit/f6077dac0e3670f5e6bc0c960192897eb4093692))

### Refactoring

- **ui:** Unify terminal rendering and component primitives ([#159](https://github.com/codersauce/red/issues/159)) ([b7de490](https://github.com/codersauce/red/commit/b7de490269299e1eb008614a3d48ec96ca93d81c))

### Other

- Document panel-focused key dispatch ([8932431](https://github.com/codersauce/red/commit/8932431423dc848a47b089df96d3e24a79f20b27))
- Improve wiki graph navigation ([2c4b371](https://github.com/codersauce/red/commit/2c4b37108b774a392a368fcdd50b5751c147bf94))
- Build first wiki ([0a7e5fb](https://github.com/codersauce/red/commit/0a7e5fb7890005c58bf0d68210e31073745eca8d))

## [0.2.4](https://github.com/codersauce/red/compare/v0.2.3...v0.2.4)

### Features

- **neotree:** Add native-style tree scrolling ([fe39cc0](https://github.com/codersauce/red/commit/fe39cc08822ea4f65511045f29faec0922cc7d37))
- **neotree:** Add theme-aware tree colors ([612df4a](https://github.com/codersauce/red/commit/612df4a33842c2dd79c50cc1b5acff0808a5d7bb))
- **editor:** Add buffer-local syntax command ([#151](https://github.com/codersauce/red/issues/151)) ([42ad7fa](https://github.com/codersauce/red/commit/42ad7fa2929bb459943b0bb5d56a1c7b8e6de1f9))
- **husk:** Add native standard library ([#149](https://github.com/codersauce/red/issues/149)) ([4a79bc4](https://github.com/codersauce/red/commit/4a79bc49c7f91ad2314e3144f9ec779bf4f55cdd))
- **git:** Extract native husk core ([7d20a52](https://github.com/codersauce/red/commit/7d20a5202cdcaf26f6e56648976c40876b595314))
- **husk:** Add full language server ([de6a77d](https://github.com/codersauce/red/commit/de6a77de942d87d0bdd051644736a0cb0f90885f))
- **editor:** Highlight matching brackets in insert mode ([27cb966](https://github.com/codersauce/red/commit/27cb966c39d8e9472f8d354d902cdae7e2f40a4d))
- **editor:** Highlight matching bracket pairs ([ed72513](https://github.com/codersauce/red/commit/ed725130c981d70c16f9e0e083d1a4de4d7a1f2d))
- **editor:** Add neovim-style comment operators ([#138](https://github.com/codersauce/red/issues/138)) ([d5a953f](https://github.com/codersauce/red/commit/d5a953f324ab99f4d1d7e9dea0dd797d595c6e72))
- **husk:** Add generic specialization and grouped imports ([50ac178](https://github.com/codersauce/red/commit/50ac178a7347065c1c8443714efa71ea1a1c3790))
- **husk:** Add crate adapter workflow ([#136](https://github.com/codersauce/red/issues/136)) ([a5e4e39](https://github.com/codersauce/red/commit/a5e4e3993cabc2553fb2aca4f8907941879d08bb))
- **neotree:** Add file management actions ([fdfe517](https://github.com/codersauce/red/commit/fdfe51731f84b4bbd42fedb47d6b0b6d468d6913))
- **git:** Make the dashboard interactive and responsive ([#130](https://github.com/codersauce/red/issues/130)) ([dadde46](https://github.com/codersauce/red/commit/dadde46ea61f605a107d091cf9570ef7e80ae781))
- **husk:** Extract standalone language runtime ([#118](https://github.com/codersauce/red/issues/118)) ([b208bdd](https://github.com/codersauce/red/commit/b208bddcb185f8aceb9f5432882f3f9569736c4e))

### Bug Fixes

- **tui:** Inset right-aligned panel badges ([c0ef016](https://github.com/codersauce/red/commit/c0ef0166d12df75abc7a7fc7a171d748f5f6f905))
- **tui:** Match neotree directory status behavior ([9e85e9d](https://github.com/codersauce/red/commit/9e85e9d5d32ed52873376e61c7e320aa17ca3e23))
- **lsp:** Prevent pathological batching hangs ([7b126be](https://github.com/codersauce/red/commit/7b126be0d96c5cdb75768161a895b0c69a88db22))
- **editor:** Preserve YAML highlighting context ([c9b3f42](https://github.com/codersauce/red/commit/c9b3f4263f041bb5f7af0e156acd2e38f183807a))
- **lsp:** Surface initialization failures ([b6ae2ce](https://github.com/codersauce/red/commit/b6ae2ced1415840a5de53f2766ddfbbfe006cfd0))
- **editor:** Report failed searches ([781649e](https://github.com/codersauce/red/commit/781649e46eca703e9206d951a7ff4a7f7dbf3584))
- **editor:** Recover from missed terminal resizes ([#143](https://github.com/codersauce/red/issues/143)) ([f4d48a0](https://github.com/codersauce/red/commit/f4d48a076043a60388872eba6d1916ca585e4130))
- **husk:** Replace deprecated toml document alias ([ddc2fd7](https://github.com/codersauce/red/commit/ddc2fd7ce1e072803bde5616f6cc0acf4cc7e9a4))
- **editor:** Keep append cursor rendering in sync ([#139](https://github.com/codersauce/red/issues/139)) ([a036b73](https://github.com/codersauce/red/commit/a036b7385f886c2e53c8b141ec1264e99df86478))
- **lsp:** Avoid waiting after kill failure ([01bfd7a](https://github.com/codersauce/red/commit/01bfd7a584427494a0a22b442dd33cf1313fe06e))
- **lsp:** Bound editor shutdown latency ([1a5bf5f](https://github.com/codersauce/red/commit/1a5bf5fdef583a7301725b7220102ffd2ab813b9))
- **logging:** Use a cross-platform default path ([#133](https://github.com/codersauce/red/issues/133)) ([4380f51](https://github.com/codersauce/red/commit/4380f51d61e0161adae2235a3e31b0de71b2f306))
- **agent:** Honor required codex hooks ([dde7842](https://github.com/codersauce/red/commit/dde784206beb04c8f43147a120113bed9c1b356d))
- **theme:** Render consistent backgrounds ([#129](https://github.com/codersauce/red/issues/129)) ([b17f85e](https://github.com/codersauce/red/commit/b17f85ef9d6318582c388c31645001c61ca5d71e))
- **plugins:** Bound pathological callback workloads ([#128](https://github.com/codersauce/red/issues/128)) ([2dbf1b6](https://github.com/codersauce/red/commit/2dbf1b6a9f876d35ffcfa575e7414daf4e636622))

### Documentation

- Screenshots ([70dc651](https://github.com/codersauce/red/commit/70dc6518dd97744342f8f7ec677ac9ed6cca5755))

### Refactoring

- **neotree:** Reuse native husk standard library ([#152](https://github.com/codersauce/red/issues/152)) ([73db294](https://github.com/codersauce/red/commit/73db2945703d0bcd123604066b7b0066e92fb242))
- **git:** Reuse native husk standard library ([#150](https://github.com/codersauce/red/issues/150)) ([1d9e093](https://github.com/codersauce/red/commit/1d9e09345868d6a5c11eca844161f1271123657a))
- **editor:** Extract state controllers and tighten hot paths ([#132](https://github.com/codersauce/red/issues/132)) ([6ed3b86](https://github.com/codersauce/red/commit/6ed3b86d9610c6d41a816447dfb67fd5cf804f36))

### Continuous Integration

- **actions:** Accelerate trusted test matrix with warp ([#141](https://github.com/codersauce/red/issues/141)) ([567d660](https://github.com/codersauce/red/commit/567d660d9760b452182616375fe6d2001b16f318))

## [0.2.3](https://github.com/codersauce/red/compare/v0.2.2...v0.2.3)

### Bug Fixes

- **lsp:** Handle large symbol results ([#126](https://github.com/codersauce/red/issues/126)) ([f15626b](https://github.com/codersauce/red/commit/f15626bff60a3e8e6218cde47c4aa21308f514f0))

## [0.2.2](https://github.com/codersauce/red/compare/v0.2.1...v0.2.2)

### Features

- **picker:** Add semantic icons and colors ([#121](https://github.com/codersauce/red/issues/121)) ([833529b](https://github.com/codersauce/red/commit/833529b64b2a5b6d25b8f0923152d0f94b2e001f))
- **lsp:** Render rich hover documentation ([#122](https://github.com/codersauce/red/issues/122)) ([326b10d](https://github.com/codersauce/red/commit/326b10db66186b16814b91084e76ecd4c44e49de))

### Bug Fixes

- **lsp:** Size and position hover dialogs ([#124](https://github.com/codersauce/red/issues/124)) ([39ade74](https://github.com/codersauce/red/commit/39ade74ffc373e3555878a1492551764f34aeac7))

### Documentation

- Document architecture and safety contracts ([#123](https://github.com/codersauce/red/issues/123)) ([0d4d649](https://github.com/codersauce/red/commit/0d4d649fae4ecbf6d53c9a38bd1952656aaf1926))

## [0.2.1](https://github.com/codersauce/red/compare/v0.2.0...v0.2.1)

### Features

- **install:** Add verified cross-platform installers ([#117](https://github.com/codersauce/red/issues/117)) ([8994b4b](https://github.com/codersauce/red/commit/8994b4bf0c232ede7bc49729fa6327d55c4f2192))

### Documentation

- **readme:** Refresh v0.2 product guide ([#119](https://github.com/codersauce/red/issues/119)) ([6e8ccc8](https://github.com/codersauce/red/commit/6e8ccc8afbe2dec74ee6f7bd850f54b7c80293b0))

### Other

- Fix Windows warning cleanup ([71031b0](https://github.com/codersauce/red/commit/71031b07ed51d529f9251c9b93d7ee29297473cb))
- Fix Windows terminal colors and key input ([55a90a7](https://github.com/codersauce/red/commit/55a90a749bc112da0cef0bacf2afc7c514eb39cf))

## [0.2.0](https://github.com/codersauce/red/compare/v0.1.1...v0.2.0)

### Features

- **tui:** Complete command names with tab ([#108](https://github.com/codersauce/red/issues/108)) ([597be02](https://github.com/codersauce/red/commit/597be02dd2b371f6beccb55e52647e472ce84d26))
- **editor:** Add branded startup splash and red theme ([#113](https://github.com/codersauce/red/issues/113)) ([12754a0](https://github.com/codersauce/red/commit/12754a09deb41cbe12b57d69936acc7c6f7edc10))
- **core:** Recover from invalid user configuration ([#109](https://github.com/codersauce/red/issues/109)) ([e7adfd7](https://github.com/codersauce/red/commit/e7adfd7e4013d2d22373efae6072b66d238ee286))
- **agent:** Show live progress in conversation pane ([#111](https://github.com/codersauce/red/issues/111)) ([b6eb4a9](https://github.com/codersauce/red/commit/b6eb4a93f8294d139f5ee76c00467f428214435d))
- **core:** Integrate Codex app-server directly ([#110](https://github.com/codersauce/red/issues/110)) ([1214f35](https://github.com/codersauce/red/commit/1214f3536b294a921cff655f19c246d243fff863))
- **agent:** Improve conversation and editor interaction ([#106](https://github.com/codersauce/red/issues/106)) ([7fb8abc](https://github.com/codersauce/red/commit/7fb8abc6023eaffedb5c1d77eae3f669321f33b2))
- **picker:** Add command and keymap discovery ([#103](https://github.com/codersauce/red/issues/103)) ([fc8bee5](https://github.com/codersauce/red/commit/fc8bee5f27e709a8859ea22e67607b976d57d947))
- **vim:** Add editing and motion parity ([#102](https://github.com/codersauce/red/issues/102)) ([4db7541](https://github.com/codersauce/red/commit/4db75418adaff44c067e1580be028622d2936937))
- **agent:** Add the native agent foundation ([#100](https://github.com/codersauce/red/issues/100)) ([539c9e4](https://github.com/codersauce/red/commit/539c9e4c14fc1a4336175bef7aeb55f020f646cd))
- **tui:** Support visual selection changes ([8715102](https://github.com/codersauce/red/commit/8715102ce0b75775d6e63fd1583f673d4b20b972))
- **editor:** Add request callbacks and character motions ([9f4f7b4](https://github.com/codersauce/red/commit/9f4f7b4041ce30ecdeffefc00253fdd496301c88))
- **husk:** Report runtime errors with source spans ([90052d9](https://github.com/codersauce/red/commit/90052d96bf674ea481e5cc0502a21eaafa4a88ae))
- **husk:** Add source-aware diagnostics ([7699175](https://github.com/codersauce/red/commit/76991751b052709b30c97ed142565e2e70549bb1))
- **husk:** Restore inlay hint parity ([d30b286](https://github.com/codersauce/red/commit/d30b2868511e437a410972e7c529b7f68abb5e3c))
- **husk:** Restore fidget parity ([62b7ea9](https://github.com/codersauce/red/commit/62b7ea983f810e2036a7d51202209796d278c927))
- **husk:** Restore barbecue parity ([fcad7f1](https://github.com/codersauce/red/commit/fcad7f14cc45ecf73d3a6be0a7d5414d623bae55))
- **husk:** Restore git plugin parity ([a100dc3](https://github.com/codersauce/red/commit/a100dc392bc3dbb9767252064cbc371af06a4462))
- **husk:** Port barbecue breadcrumbs ([6304a64](https://github.com/codersauce/red/commit/6304a64106ce50561a7851ed8e50fbc076bd27c4))
- **husk:** Port fidget progress ([2501499](https://github.com/codersauce/red/commit/2501499edb3a3031a51c0442ab2a6941a07ae2f9))
- **husk:** Port inlay hints ([f165aaf](https://github.com/codersauce/red/commit/f165aafa0007244a2e4ba423fce988c93da3f32d))
- **husk:** Port session restore ([2696428](https://github.com/codersauce/red/commit/2696428acfa22a81ac8534cad01f41da96e26415))
- **husk:** Restore project search parity ([17b1f75](https://github.com/codersauce/red/commit/17b1f75d689078ebd3a396c844610ecba00ace72))
- **husk:** Restore theme browser parity ([3488f06](https://github.com/codersauce/red/commit/3488f0603f45905d2d30b06dbab0b474b78a8f5e))
- **husk:** Port buffer picker ([a08b1da](https://github.com/codersauce/red/commit/a08b1da4e8631513226723812ad49a55ce16e134))
- **husk:** Restore neotree sidebar ([575a1fb](https://github.com/codersauce/red/commit/575a1fb8b153bea42c01d4971553e7885a7d6636))
- **husk:** Port core plugins to runtime ([23746f8](https://github.com/codersauce/red/commit/23746f89cda63caea5388160026486ad27ffea46))
- **highlight:** Add husk syntax support ([44c3dbc](https://github.com/codersauce/red/commit/44c3dbc5e76108a1ba240b049e9d8d00e35cba3f))
- **plugin:** Replace deno runtime with husk ([9fa163b](https://github.com/codersauce/red/commit/9fa163b3b8c0de3c4086e536bfbf90c2fe10619b))
- **lua:** Add syntax and lsp support ([032f8d3](https://github.com/codersauce/red/commit/032f8d32f019da05cede75217a90b17fce2cdebf))
- **themes:** Port nvim color schemes ([#95](https://github.com/codersauce/red/issues/95)) ([a90cd73](https://github.com/codersauce/red/commit/a90cd73b77ff5ff8d81c1af125f2e5e94a4f265e))
- **highlighter:** Add powershell syntax support ([3a4007c](https://github.com/codersauce/red/commit/3a4007c2619a0b596e86a64f3d2d95a774654b1c))
- **keymap:** Add select-all leader binding ([147838f](https://github.com/codersauce/red/commit/147838f356ae8ff7bc04d592e6fb21c934c50fae))
- **editor:** Replace visual selections on paste ([620ecfa](https://github.com/codersauce/red/commit/620ecfa074f0c033688249f5311b57fe88519796))
- **editor:** Expand vim motion support ([549caa9](https://github.com/codersauce/red/commit/549caa93d9e3d8cd35d8ff68bc3964f92c570f53))
- **git:** Add native git integration ([aa4624a](https://github.com/codersauce/red/commit/aa4624ad63ead1b174c4b7eb1aaaf4e51f8aa709))
- **picker:** Toggle hidden and ignored files ([f9541e5](https://github.com/codersauce/red/commit/f9541e58c07542ef593967ee9874e2cec0fd74e2))

### Bug Fixes

- **picker:** Prioritize command actions on narrow screens ([#114](https://github.com/codersauce/red/issues/114)) ([c71c383](https://github.com/codersauce/red/commit/c71c383ef27d6088288d82d1b8e9a00d9a421c4d))
- **neotree:** Prevent instruction budget exhaustion ([#112](https://github.com/codersauce/red/issues/112)) ([82dd6ae](https://github.com/codersauce/red/commit/82dd6ae80a07693c6dfd387eaf89f7847ee1ddcb))
- **tui:** Report no-op action boundaries ([798643a](https://github.com/codersauce/red/commit/798643a2a2e747a855b97520f143a1346045a787))
- **git:** Render hunk navigation immediately ([#104](https://github.com/codersauce/red/issues/104)) ([696b76d](https://github.com/codersauce/red/commit/696b76dd86699a1dc81dfcf057b9ddecc71853f4))
- **tui:** Keep wrapped motion bottom anchored ([6ec6978](https://github.com/codersauce/red/commit/6ec697860f6611a2341d9a94e38af7e8b6ccb761))
- **editor:** Render command feedback after execution ([#101](https://github.com/codersauce/red/issues/101)) ([601b815](https://github.com/codersauce/red/commit/601b8157b9fe4ff6a35946ab075f1f0723ff58a0))
- **core:** Harden crash-prone editor paths ([#96](https://github.com/codersauce/red/issues/96)) ([26502b9](https://github.com/codersauce/red/commit/26502b9c8b8e704e14c71c96acfdaefe5a8b16db))
- **core:** Use production snapshots in self-check ([#97](https://github.com/codersauce/red/issues/97)) ([33de146](https://github.com/codersauce/red/commit/33de146b5b3b8b1ed7c702a8c9fa4bb472bea7f5))
- **editor:** Handle bracketed paste during resize ([cff7b92](https://github.com/codersauce/red/commit/cff7b9260442e7398781b745f8cecf7b003deed8))
- **husk:** Preserve integer division semantics ([a09b1c4](https://github.com/codersauce/red/commit/a09b1c490d78cb55654f26fe7ce4e1ee3ab52dac))
- **editor:** Repair theme and focus cursor behavior ([abf3709](https://github.com/codersauce/red/commit/abf3709968b55b7c65029ca8a09b172dd5dd6d74))
- **plugins:** Use serialized theme field names ([ccb36db](https://github.com/codersauce/red/commit/ccb36db56d88ab9946c23b86bb7dc41404a1f1e2))
- **husk:** Print diagnostics without rust prefix ([a34be6e](https://github.com/codersauce/red/commit/a34be6e83fb48267ed57e71f7efb2ab2985e759b))
- **husk:** Preserve project search history ([e7903de](https://github.com/codersauce/red/commit/e7903dea8b4b2fc9d0f5fbc45e6aa80d5be83ef2))
- **husk:** Sort inlay hints by position ([dd8a5a3](https://github.com/codersauce/red/commit/dd8a5a37271d76d6e53210eb8c23e2c1426e7465))
- **theme:** Enforce synthetic cursor contrast ([cbe586a](https://github.com/codersauce/red/commit/cbe586aca3d816381c5f198297d7c65c32d3b9b3))
- **editor:** Render tabs at configured stops ([4a170ad](https://github.com/codersauce/red/commit/4a170ad31d0b13062cece0dbfa50a7c8a6ae25a5))
- **theme:** Enforce accessible selection contrast ([45aac5d](https://github.com/codersauce/red/commit/45aac5dedb92702758da94df773bd31dcb0f7579))
- **neotree:** Keep selection and backgrounds visible ([1438125](https://github.com/codersauce/red/commit/143812578ee376dee03928d00d6a6610844b9ae2))
- **editor:** Prevent visual delete cursor underflow ([b73f0e6](https://github.com/codersauce/red/commit/b73f0e6c5be634ec04661f4f8adc9ba81f8f068e))
- **highlight:** Compose javascript family queries ([8ef42aa](https://github.com/codersauce/red/commit/8ef42aa8d4c8b1f050980497850efd32f24dec26))

### Performance

- **editor:** Optimize rendering and interactive hot paths ([#115](https://github.com/codersauce/red/issues/115)) ([5744fb2](https://github.com/codersauce/red/commit/5744fb2161e2bb97912b3dc80fdb16bbfc45f154))
- **tui:** Retain previous render frame ([#99](https://github.com/codersauce/red/issues/99)) ([9dab057](https://github.com/codersauce/red/commit/9dab05752a50970593eb1be1900c2fe0fa3a4c8b))
- **husk:** Optimize cursor plugin execution ([5a35292](https://github.com/codersauce/red/commit/5a352929542c28f51ee310705487a1fe4f5aee50))

### Documentation

- **plugin:** Document husk runtime accurately ([#98](https://github.com/codersauce/red/issues/98)) ([985c743](https://github.com/codersauce/red/commit/985c743666ca5c8ba9ec9632ac3a1fd23ef91d38))

### Refactoring

- **husk:** Use snake case plugin APIs ([42986d5](https://github.com/codersauce/red/commit/42986d583f2a2122b2bbf2f6305afe04cbd5b8e0))

### Testing

- **editor:** Cover focused panel cursor repaint ([47497b7](https://github.com/codersauce/red/commit/47497b7237eeedeea6915bb2562c7df0ab280088))
- **editor:** Cover visual paste size changes ([d7c8730](https://github.com/codersauce/red/commit/d7c8730038554ddfb42362362b0f7db8261c28f7))

### Maintenance

- **github:** Highlight husk files as rust ([ae5c43b](https://github.com/codersauce/red/commit/ae5c43bb315d275cbc1a63fb86c42c182d3d7393))

## [0.1.1](https://github.com/codersauce/red/compare/v0.1.0...v0.1.1)

### Bug Fixes

- **ci:** Normalize release checks across platforms ([571cf5c](https://github.com/codersauce/red/commit/571cf5c9b7cf02a48c97b0251b3b1f37af404f85))
- **release:** Make packaged runtime self-contained ([3c2c5e3](https://github.com/codersauce/red/commit/3c2c5e38810ba98dc0de43e5e62df81892455ffa))

## [0.1.0](https://github.com/codersauce/red/releases/tag/v0.1.0)

- Initial release.

<!-- generated by git-cliff -->
