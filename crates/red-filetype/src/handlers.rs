//! Conditional name rules. Keep one dispatch per Neovim detector and share
//! decisions (assembly, shells, Modula-2, etc.) across all of their selectors.

use regex::Regex;
use std::borrow::Cow;

use super::{Context, Dialect, Document, Handler, contents::is_zone};

impl Document<'_> {
    fn any(&self, count: usize, re: &Regex) -> bool {
        self.lines(count).any(|l| re.is_match(&l))
    }

    fn joined(&self, count: usize) -> String {
        self.lines(count).collect()
    }
}

impl Context<'_> {
    pub(super) fn handle(&self, handler: Handler, dialect: &mut Dialect) -> Option<Cow<'_, str>> {
        use Handler::*;
        let doc = self.doc;
        let name = self.path.tail;
        let path = self.path.absolute;
        let config = &self.detector.config;
        let first = doc.first();
        let first = first.as_ref();
        if let Some(preference) = preference_key(handler).and_then(|key| config.name(key)) {
            return Some(preference.into());
        }
        let ft = match handler {
            App => self.erlang_app()?,
            Asa => "aspvbs",
            Asm => return Some(self.assembly(dialect)),
            Asp => if doc.joined(3).to_ascii_lowercase().contains("perlscript") { "aspperl" } else { "aspvbs" },
            Bas => self.basic(),
            Bash => self.shell("bash", dialect, false)?,
            Bindzone => is_zone(&doc.joined(4)).then_some("bindzone")?,
            Btm => if config.flag("dosbatch_syntax_for_btm") { "dosbatch" } else { "btm" },
            Cfg => if re!(r"(?i)(?:eio|mmc|moc|proc|sio|sys):cfg").is_match(first) { "rapid" } else { "cfg" },
            Change => self.change(),
            Changelog | News => if first.to_ascii_lowercase().contains("; urgency=") {
                "debchangelog"
            } else if matches!(handler, Changelog) { "changelog" } else { return None },
            Cl => if doc.joined(4).contains("/*") { "opencl" } else { "lisp" },
            Class => (!first.as_bytes().starts_with(&[0xca, 0xfe, 0xba, 0xbe])).then_some("stata")?,
            Cls => self.class_file(),
            Cmd => if re!(r"MEMORY|SECTIONS|^(?:--\S|//)").is_match(&doc.joined(20)) {
                "lnk"
            } else if first.starts_with("/*") { "rexx" } else { "dosbatch" },
            Control => if first.starts_with("Source:") || first.starts_with("Package:") {
                "debcontrol"
            } else if first.starts_with("Tests:") || first.starts_with("Test-Command:") { "autopkgtest" } else { return None },
            Copyright => first.starts_with("Format:").then_some("debcopyright")?,
            Cpp => if config.flag("cynlib_syntax_for_cpp") { "cynlib" } else { "cpp" },
            Csh => self.c_shell(false, false)?,
            Dat => if re!(r"(?i)(?:^upstream(?:\..*)?|.*\.upstream)\.dat$").is_match(name) {
                "upstreamdat"
            } else if let Some(value) = config.name("filetype_dat") {
                value
            } else { re!(r"(?i)^\s*(?:&\w+|defdat\b)").is_match(&doc.nonblank()).then_some("krl")? },
            Decl => doc.any(3, re!(r"(?i)^<!sgml")).then_some("sgmldecl")?,
            Def | Mod => self.module(handler, dialect)?,
            Dep3patch => (name != "series" && doc.lines(100).take_while(|l| !l.starts_with("---"))
                .any(|l| re!(r"^(?:Description|Subject|Origin|Bug|Forwarded|Author|From|Reviewed-by|Acked-by|Last-Updated|Applied-Upstream):").is_match(&l))).then_some("dep3patch")?,
            Dsp => if name.starts_with("Makefile") || name.starts_with("makefile")
                || doc.any(200, re!(r"#|Microsoft Developer Studio Project File|^!MESSAGE This is not a valid makefile\\.|^!(?:IF,ELSEIF,ENDIF)|^SOURCE=")) {
                "make"
            } else { "faust" },
            Dtrace => doc.lines(100).find_map(|line| {
                if re!(r"(?i)^(?:module|import)\b").is_match(&line) { Some("d") }
                else if re!(r"^#!\S+dtrace|#pragma\s+D\s+option|:\S*:\S*:").is_match(&line) { Some("dtrace") }
                else { None }
            }).unwrap_or("d"),
            E => if doc.any(100, re!(r"^\s*(?:<'|'>)\s*$")) { "specman" } else { "eiffel" },
            Edn => if re!(r"(?i)^\s*\(\s*edif\b").is_match(first) { "edif" } else { "clojure" },
            Ent => if doc.lines(5).find(|l| !l.trim().is_empty()).is_some_and(|l| l.trim_start().starts_with(['#', '{'])) {
                "cl"
            } else { "dtd" },
            Euphoria => "euphoria3",
            Ex => if doc.any(100, re!(r"(?i)^(?:--|ifdef\b|include\b)")) { "euphoria3" } else { "elixir" },
            F | Fs => if re!(r"(?i)^(?:\{(?:\s|$)|optional\s)").is_match(&doc.nonblank())
                || doc.any(100, re!(r"^[:(\\] ")) {
                "forth"
            } else if matches!(handler, F) { "fortran" } else { "fsharp" },
            Foam => {
                let mut lines = doc.lines(15);
                (lines.any(|l| l.starts_with("FoamFile")) && lines.any(|l| l.trim_start().starts_with("object"))).then_some("foam")?
            }
            Frm => if first == "VERSION 5.00" || doc.lines(5).any(|l| visual_basic(&l)) { "vb" } else { "form" },
            FvwmV1 | FvwmV2 => {
                *dialect = Dialect::Fvwm(if matches!(handler, FvwmV1) { 1 } else { 2 });
                "fvwm"
            }
            Git => re!(r"^(?:[[:xdigit:]]{40,}\b|ref: )").is_match(first).then_some("git")?,
            Haredoc => (config.flag("filetype_haredoc") && doc.facts()?.hare_module(path, config.depth())).then_some("haredoc")?,
            Header => {
                let c = config.flag("c_syntax_for_h");
                if doc.any(200, re!(r"(?i)^@(?:interface|end|class)")) {
                    if c { "objc" } else { "objcpp" }
                } else if c { "c" } else if config.flag("ch_syntax_for_h") { "ch" } else { "cpp" }
            }
            Help => re!(r"(?:^|\s)vim:(?:.*[:\s])?(?:ft|filetype)=help(?:[:\s]|$)").is_match(&doc.last()).then_some("help")?,
            Hook => (first == "[Trigger]").then_some("confini")?,
            Html => self.html(),
            Hw => if first.to_ascii_lowercase().contains("<?php") { "php" } else { "virata" },
            I => return Some(self.swig_or_assembly(dialect)),
            Idl => if doc.any(50, re!(r#"(?i)^\s*import\s+"(?:unknwn|objidl)"\.idl"#)) { "msidl" } else { "idl" },
            Inc => return Some(self.include(dialect)),
            Inp => if first.contains("%%") { "tex" } else if first.starts_with('*') { "abaqus" }
                else { doc.any(500, re!(r"(?i)^header surface data")).then_some("trasys")? },
            Install => if first.to_ascii_lowercase().contains("<?php") { "php" } else { self.shell("bash", dialect, false)? },
            Int => if objectscript(first) { "objectscript_routine" } else { "hex" },
            Ksh => self.shell("ksh", dialect, false)?,
            Ll => if re!(r";|\b(?:source_filename|target)\b").is_match(first) { "llvm" }
                else if doc.lines(100).any(|l| l.trim_start().starts_with('%')) { "lex" } else { "lifelines" },
            Log => log_file(path)?,
            Lpc => if config.flag("lpc_syntax_for_c") && doc.any(12, re!(r"^(?://|inherit|private|protected|nosave|string|object|mapping|mixed)")) { "lpc" } else { "c" },
            Lsl => if re!(r"^\s*%|:\s*trait\s*$").is_match(&doc.nonblank()) { "larch" } else { "lsl" },
            M => self.matlab(),
            M4 => if name.ends_with("html.m4") { "htmlm4" } else if name.contains("fvwm2rc") { "fvwm2m4" }
                else if name == "aclocal.m4" || doc.any(200, re!(r"^\s*A[CMSUT]_")) || doc.facts().is_some_and(|fs| fs.autoconf(path)) { "config" }
                else { "m4" },
            Mac => if objectscript(first) { "objectscript_routine" } else { return Some(self.assembly(dialect)) },
            Make => {
                if let Some(flavor) = self.make_flavor() {
                    *dialect = Dialect::Make(flavor.to_owned());
                }
                "make"
            }
            Markdown => "markdown",
            Mc => if doc.lines(20).map(|l| l.trim_start().to_ascii_lowercase())
                .find(|s| s.starts_with([';', '#']) || s.starts_with("dnl")).is_some_and(|s| s.starts_with(';')) {
                "msmessages"
            } else { "m4" },
            Me => (!matches!(name.to_ascii_lowercase().as_str(), "read.me" | "click.me")).then_some("nroff")?,
            Mm => if doc.any(20, re!(r"(?i)^\s*(?:#\s*(?:include|import)\b|@import\b|/\*)")) { "objcpp" } else { "nroff" },
            Mms => if doc.lines(20).find(|l| re!(r"^\s*(?:%|//|#)|^\*").is_match(l))
                .is_some_and(|l| l.trim_start().starts_with('#')) { "make" } else { "mmix" },
            Modutils => (!doc.facts().is_some_and(|fs| fs.executable(path))).then_some("modconf")?,
            Mp => { *dialect = Dialect::MetaFun; "mp" }
            Nroff => doc.any(5, re!(r#"^(?:[.']\s*(?:TH|D[dt]|S[Hh]|d[es]1?|so)\s+\S|[.']\s*ig\b|(?:[.']\s*)?\\")"#)).then_some("nroff")?,
            PacmanLog => doc.facts()?.exists(path).then_some("pacmanlog")?,
            Patch => if re!(r"^From [[:xdigit:]]{40,} Mon Sep 17 00:00:00 2001$").is_match(first) { "gitsendemail" } else { "diff" },
            Perl => ((first.starts_with('#') && first.to_ascii_lowercase().contains("perl"))
                || doc.any(30, re!(r"(?i)^use\s+\w"))).then_some("perl")?,
            Pl => if prolog(&doc.nonblank()) { "prolog" } else { "perl" },
            Pm => if first.contains("XPM2") { "xpm2" } else if first.contains("XPM") { "xpm" } else { "perl" },
            Pp => if pascal(&doc.nonblank()) { "pascal" } else { "puppet" },
            Prg => if rapid(&doc.nonblank()) { "rapid" } else { "clipper" },
            Printcap | Termcap => {
                *dialect = Dialect::PrintCap(if matches!(handler, Printcap) { "print" } else { "term" });
                "ptcap"
            }
            ProgressCweb => if first.to_ascii_lowercase().starts_with("&analyze") || doc.line(2).to_ascii_lowercase().starts_with("&global-define") { "progress" } else { "cweb" },
            ProgressPascal => if doc.lines(10).find(|l| !l.trim().is_empty()).is_some_and(|l| pascal(&l)) { "pascal" } else { "progress" },
            Proto => if doc.line(1).contains("/* Generated automatically */") { "c" }
                else if re!(r".;$").is_match(&doc.line(1)) { "cpp" } else {
                    prolog(&doc.nonblank()).then_some("prolog")?
                },
            Psf => re!(r"(?i)^\s*(?:distribution|installed_software|root|bundle|product)\s*$").is_match(first).then_some("psf")?,
            R => self.r_language(),
            Rc => (!path.contains("/etc/Muttrc.d/")).then_some("rc")?,
            Redif => doc.any(5, re!(r"(?i)^template-type:")).then_some("redif")?,
            Reg => re!(r"(?i)^(?:regedit[0-9]*|windows registry editor version [0-9]*\.[0-9]*)\s*$").is_match(first).then_some("registry")?,
            Rul => if doc.joined(6).to_ascii_lowercase().contains("installshield") { "ishd" } else { "diva" },
            Rules => self.rule_file(),
            Sa => if doc.lines(4).any(|l| l.starts_with(';')) { "tiasm" } else { "sather" },
            Sc => if doc.any(25, re!(r"var\s<|\^this.*|\|[a-zA-Z0-9]+\||\+\s[a-zA-Z0-9]*\s\{|\*ar\s")) { "supercollider" } else { "scala" },
            Scd => if re!(r#"^\S+\([0-9][0-9A-Za-z]*\)(?:\s+"[^"]*"){0,2}$"#).is_match(first) { "scdoc" } else { "supercollider" },
            Sgml => {
                let text = doc.joined(5);
                if text.contains("linuxdoc") { "sgmllnx" }
                else if re!(r"<!DOCTYPE.*DocBook").is_match(&text) {
                    *dialect = Dialect::DocBook { format: "sgml", version: 4 };
                    "docbk"
                } else { "sgml" }
            }
            Sh => self.shell(first, dialect, false)?,
            Sig => {
                let s = doc.nonblank();
                if re!(r"^\s*(?:/\*|%|sig\s+[a-zA-Z])").is_match(&s) { "lprolog" }
                else { re!(r"^\s*(?:\(\*|(?:signature|structure)\s+[a-zA-Z])").is_match(&s).then_some("sml")? }
            }
            Sil => if doc.lines(100).find(|l| !l.trim().is_empty()).is_some_and(|l| l.trim_start().starts_with(['\\','%'])) { "sile" } else { "sil" },
            Smi => if re!(r"(?i)\bsmil\b").is_match(first) { "smil" } else { "mib" },
            Sql => "sql",
            Src => re!(r"(?i)^\s*(?:&\w+|(?:global\s+)?def(?:fct)?\b)").is_match(&doc.nonblank()).then_some("krl")?,
            Sys => if rapid(&doc.nonblank()) { "rapid" } else { "bat" },
            Tcsh | TcshExtension => self.c_shell(true, false)?,
            Tex => self.tex(),
            Tf => if doc.lines(usize::MAX).any(|l| !l.trim().is_empty() && !l.trim_start().starts_with([';', '/'])) { "terraform" } else { "tf" },
            Ttl => if re!(r"(?i)^@?(?:prefix|base)").is_match(first) { "turtle" } else { "teraterm" },
            Txt => (!re!(r"vim:.*ft=help").is_match(&doc.last())).then_some("text")?,
            Typ => if doc.any(200, re!(r"^CASE\s?=\s?(?:SAME|LOWER|UPPER|OPPOSITE)$|^TYPE\s")) { "sql" } else { "typst" },
            Uci => doc.lines(3).take_while(|l| l.trim().is_empty() || l.trim_start().starts_with('#')
                || re!(r"^\s*(?:[cp]|config|package)\s+\S").is_match(l))
                .any(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#')).then_some("uci")?,
            V => self.verilog(),
            Vba => if re!(r##"^["#] Vimball Archiver"##).is_match(first) { "vim" } else { "vb" },
            Web => if doc.lines(5).any(|l| l.starts_with('%')) { "web" } else { "winbatch" },
            Xfree86V3 => {
                if re!(r"\bXConfigurator\b").is_match(first) { *dialect = Dialect::Xfree86(3); }
                "xf86conf"
            }
            Xfree86V4 => { *dialect = Dialect::Xfree86(4); "xf86conf" }
            Xml => self.xml(dialect),
            Y => doc.lines(100).find_map(|l| {
                if l.trim_start().starts_with('%') { Some("yacc") }
                else if re!(r"(?i)^\s*(?:#|class\b)").is_match(&l) && !re!(r"(?i)^\s*#\s*include").is_match(&l) {
                    Some("racc")
                } else { None }
            }).unwrap_or("yacc"),
        };
        Some(Cow::Borrowed(ft))
    }
}

// These preferences take precedence over any content check. The few
// preferences that only affect a default live next to the decision.
fn preference_key(handler: Handler) -> Option<&'static str> {
    use Handler::*;
    Some(match handler {
        App => "filetype_app",
        Asa => "filetype_asa",
        Asp => "filetype_asp",
        Bas => "filetype_bas",
        Cfg => "filetype_cfg",
        Cls => "filetype_cls",
        Dsp => "filetype_dsp",
        E | Ex | Euphoria => "filetype_euphoria",
        F => "filetype_f",
        Frm => "filetype_frm",
        Fs => "filetype_fs",
        I => "filetype_i",
        Inc => "filetype_inc",
        Int => "filetype_int",
        Lsl => "filetype_lsl",
        M => "filetype_m",
        Mac => "filetype_mac",
        Markdown => "filetype_md",
        Pl => "filetype_pl",
        Pp => "filetype_pp",
        Prg => "filetype_prg",
        ProgressCweb => "filetype_w",
        ProgressPascal => "filetype_p",
        Sig => "filetype_sig",
        Sql => "filetype_sql",
        Src => "filetype_src",
        Sys => "filetype_sys",
        Typ => "filetype_typ",
        V => "filetype_v",
        _ => return None,
    })
}

fn log_file(path: &str) -> Option<&'static str> {
    let lower = path.to_ascii_lowercase();
    [
        ("upstream", "upstreamlog"),
        ("upstreaminstall", "upstreaminstalllog"),
        ("usserver", "usserverlog"),
        ("usw2kagt", "usw2kagtlog"),
    ]
    .into_iter()
    .find_map(|(prefix, id)| {
        let (_, suffix) = lower.split_once(prefix)?;
        ((suffix.starts_with('.') || (prefix == "upstream" && suffix.starts_with('-')))
            && suffix.contains(".log"))
        .then_some(id)
    })
}

fn visual_basic(line: &str) -> bool {
    re!(r"(?i)^\s*(?:Attribute\s+VB_Name|Begin\s+(?:VB\.|\{(?:[[:xdigit:]]+-)+[[:xdigit:]]+\}))")
        .is_match(line)
}

fn objectscript(line: &str) -> bool {
    re!(r"(?i)^\s*routine\s+[%a-z][%a-z0-9_.]*(?:\s*[\[;]|$)")
        .is_match(line.trim_start_matches('\u{feff}'))
}

fn prolog(line: &str) -> bool {
    re!(r"(?i)\bprolog\b|^\s*(?::-|%+(?:\s|$)|/\*)|\.\s*$").is_match(line)
}

fn pascal_keyword(line: &str) -> bool {
    re!(r"(?i)^\s*(?:program|unit|library|uses|begin|procedure|function|const|type|var)\b")
        .is_match(line)
}

fn pascal(line: &str) -> bool {
    pascal_keyword(line) || re!(r"^\s*(?:\{|\(\*|//)").is_match(line)
}

fn rapid(line: &str) -> bool {
    re!(r"(?i)^\s*(?:%%%|module\s+\w+\s*(?:\(|$))").is_match(line)
}

impl Context<'_> {
    fn erlang_app(&self) -> Option<&'static str> {
        let index = self
            .doc
            .lines(100)
            .position(|l| !l.trim().is_empty() && !l.trim_start().starts_with('%'))?;
        let data = self
            .doc
            .lines(index + 10)
            .skip(index)
            .filter(|l| !l.trim_start().starts_with('%'))
            .collect::<Vec<_>>()
            .join(" ");
        let fields = data.trim_start().strip_prefix('{')?;
        let mut fields = fields.split(',');
        let name = self.path.tail.rsplit_once('.')?.0;
        let name = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
        (fields.next()?.trim() == "application"
            && fields.next()?.trim().trim_matches('\'') == name
            && fields.next().is_some())
        .then_some("erlang")
    }

    fn asm_syntax(&self) -> Option<Cow<'static, str>> {
        for line in self.doc.lines(5) {
            if let Some(m) = re!(r"(?i)(?:^|\s)asmsyntax=([a-z0-9]+)(?:\s|$)").captures(&line) {
                return Some(Cow::Owned(m[1].to_ascii_lowercase()));
            }
        }
        let mut saw_block = false;
        for line in self.doc.lines(50) {
            saw_block |= line.starts_with("/*");
            if line.starts_with("; Listing generated by Microsoft")
                || re!(r"(?i)^(?:CONST|_BSS|_DATA|_TEXT)\s+SEGMENT\b|\.(?:[2-6]86P?|XMM)\b")
                    .is_match(&line)
            {
                return Some("masm".into());
            }
            if line.contains("Texas Instruments Incorporated")
                || (line.starts_with('*') && !saw_block)
            {
                return Some("tiasm".into());
            }
            if re!(r"(?i)\.(?:title|ident|macro|subtitle|library)\b").is_match(&line) {
                return Some("vmasm".into());
            }
        }
        None
    }

    fn assembly(&self, dialect: &mut Dialect) -> Cow<'_, str> {
        let id = self.asm_syntax().unwrap_or_else(|| {
            self.detector
                .config
                .name("asmsyntax")
                .unwrap_or("asm")
                .into()
        });
        *dialect = Dialect::Assembly(id.to_string());
        id
    }

    fn basic(&self) -> &'static str {
        for line in self.doc.lines(100) {
            if visual_basic(&line) {
                return "vb";
            }
            let keyword = re!(
                r"(?i)^\s*(?:extern|var|enum|private|scope|union|byref|operator|constructor|delete|namespace|public|property|with|destructor|using)\b"
            );
            if keyword.find(&line).is_some_and(|m| !line[m.end()..].trim_start().starts_with([':', '=', '(']))
                || re!(r"(?i)^\s*(?:/'|#\s*[a-z]+|option\s+(?:byval|dynamic|escape|(?:no)?gosub|nokeyword|private|static)\b|(?:''|rem)\s*\$lang\b|def(?:byte|longint|short|ubyte|uint|ulongint|ushort)\b)").is_match(&line) {
                return "freebasic";
            }
            if re!(r"(?i)^\s*(?:\$[a-z]+|option\s+(?:_explicit|_?explicitarray)\b)").is_match(&line)
            {
                return "qb64";
            }
        }
        "basic"
    }

    fn change(&self) -> &'static str {
        if self.doc.first().starts_with(['#', '!']) {
            return "ch";
        }
        for line in self.doc.lines(10) {
            if line.starts_with('@') {
                return "change";
            }
            if line.contains("MODULE") {
                return "chill";
            }
            if re!(r"(?i)main\s*\(|#\s*include|//").is_match(&line) {
                return "ch";
            }
        }
        "chill"
    }

    fn class_file(&self) -> &'static str {
        let first = self.doc.first();
        if re!(r"^#!.*\b(?:rexx|regina)\b").is_match(&first) {
            return "rexx";
        }
        if first == "VERSION 1.0 CLASS" {
            return "vb";
        }
        let line = self
            .doc
            .lines(usize::MAX)
            .find(|s| {
                !s.trim().is_empty()
                    && !re!(r"(?i)^\s*(?:import|include|includegenerator)\b").is_match(s)
            })
            .unwrap_or_default();
        if re!(r"(?i)^\s*class\s+[%a-z][%a-z0-9_.]*(?:\s+extends\b|\s*[\[{]|$)").is_match(&line) {
            "objectscript"
        } else if line.starts_with(['%', '\\']) {
            "tex"
        } else if re!(r"^\s*(?:/\*|::\w)").is_match(&line) {
            "rexx"
        } else {
            "st"
        }
    }

    fn html(&self) -> &'static str {
        for line in self.doc.lines(40) {
            if re!(r"@(?:if|for|defer|switch)|\*ng(?:If|For|Switch|TemplateOutlet)|\bng-(?:template|content)").is_match(&line) {
                return "htmlangular";
            }
            if re!(r"\bDTD\s+XHTML\s").is_match(&line) {
                return "xhtml";
            }
            if re!(r"(?i)\{%\s*(?:autoescape|block|comment|csrf_token|cycle|debug|extends|filter|firstof|for|if|ifchanged|include|load|lorem|now|query_string|regroup|resetcycle|spaceless|templatetag|url|verbatim|widthratio|with)\b|\{#\s+").is_match(&line) {
                return "htmldjango";
            }
            if line.contains("<extend") || line.contains("<super>") {
                return "superhtml";
            }
        }
        "html"
    }

    fn swig_or_assembly(&self, dialect: &mut Dialect) -> Cow<'_, str> {
        for line in self.doc.lines(50) {
            if line.trim_start().starts_with(';') || line.starts_with('*') {
                return self.assembly(dialect);
            }
            if re!(r"^\s*%(?:\{|addmethods|apply|beginfile|clear|constant|define|echo|enddef|endoffile|extend|feature|fragment|ignore|import|importfile|include|includefile|inline|insert|keyword|module|name|namewarn|native|newobject|parms|pragma|rename|template|typedef|typemap|types|varargs|warn)").is_match(&line) {
                return "swig".into();
            }
        }
        "progress".into()
    }

    fn include(&self, dialect: &mut Dialect) -> Cow<'static, str> {
        if objectscript(&self.doc.first()) {
            return "objectscript_routine".into();
        }
        for line in self.doc.lines(20) {
            if line.to_ascii_lowercase().contains("perlscript") {
                return "aspperl".into();
            }
            if line.contains("<%") {
                return "aspvbs".into();
            }
            if line.contains("<?") {
                return "php".into();
            }
            if re!(r"^\s(?:\{|\(\*)").is_match(&line) || pascal_keyword(&line) {
                return "pascal".into();
            }
            if re!(r"^\s*(?:inherit |require |[A-Z][A-Za-z0-9_:$\x7b\x7d/]*\s+\??[?:+.]?=.? )")
                .is_match(&line)
            {
                return "bitbake".into();
            }
        }
        if let Some(id) = self.asm_syntax() {
            *dialect = Dialect::Assembly(id.to_string());
            return id;
        }
        "pov".into()
    }

    fn matlab(&self) -> &'static str {
        let mut default = "matlab";
        for line in self.doc.lines(100) {
            let l = line.trim_start();
            if l.starts_with("/*") {
                default = "objc";
            }
            if re!(r"(?i)^(?://|@import\b|#\s*(?:import|include|define|if|ifn?def|undef|line|error|pragma)\b)").is_match(l) {
                return "objc";
            }
            if re!(r"(?i)^(?:#|%!|unwind_protect\b)|(?:^|;)\s*end(?:_try_catch|classdef|enumeration|events|methods|parfor|properties)\b").is_match(l) {
                return "octave";
            }
            if l.starts_with('%') {
                return "matlab";
            }
            if l.starts_with("(*") {
                return "mma";
            }
            if re!(r"(?i)^(?:type\b|var\b|--)").is_match(l) {
                return "murphi";
            }
        }
        default
    }

    fn make_flavor(&self) -> Option<&str> {
        let config = &self.detector.config;
        match self.path.tail {
            "BSDmakefile" => return Some("bsd"),
            "GNUmakefile" => return Some("gnu"),
            _ => {}
        }
        if let Some(flavor) = config.name("make_flavor") {
            return Some(flavor);
        }
        if config.flag("make_microsoft") {
            return Some("microsoft");
        }
        for line in self.doc.lines(1000) {
            if re!(r"(?i)^\s*!\s*(?:ifn?(?:def)?|include|message|error)\b").is_match(&line) {
                return Some("microsoft");
            }
            if re!(r"^\.(?:export|error|for|if(?:n?(?:def|make))?|info|warning)\b").is_match(&line)
            {
                return Some("bsd");
            }
            if re!(r"^ *(?:ifn?(?:eq|def)|define|override)\b|\$[({][a-z-]+\s+\S+").is_match(&line) {
                return Some("gnu");
            }
        }
        None
    }

    fn module(&self, handler: Handler, dialect: &mut Dialect) -> Option<&str> {
        let def = matches!(handler, Handler::Def);
        let config = &self.detector.config;
        if def && self.doc.first().contains("%%") {
            return Some("tex");
        }
        let override_id = config.name(if def { "filetype_def" } else { "filetype_mod" });
        let line = self.doc.nonblank();
        if override_id == Some("modula2")
            || re!(r"\bMODULE\s+\w+\s*(?:\[.*\]\s*)?;|^\s*\(\*").is_match(&line)
        {
            let mut name = config
                .name("modula2_default_dialect")
                .unwrap_or("pim")
                .to_owned();
            let mut extension = config
                .name("modula2_default_extension")
                .unwrap_or("")
                .to_owned();
            for l in self.doc.lines(200) {
                if let Some(m) = re!(r"\(\*!m2([a-zA-Z0-9]+)(?:\+([a-zA-Z0-9]+))?\*\)").captures(&l)
                {
                    if matches!(&m[1], "iso" | "pim" | "r10") {
                        name = m[1].to_string();
                    }
                    if m.get(2).is_some_and(|v| v.as_str() == "gm2") {
                        extension = "gm2".to_string();
                    }
                    break;
                }
            }
            *dialect = Dialect::Modula2 {
                dialect: name,
                extension,
            };
            return Some("modula2");
        }
        if let Some(value) = override_id {
            return Some(value);
        }
        if def {
            return Some("def");
        }
        if re!(r"(?i)\bgo\.mod$").is_match(self.path.absolute) {
            return Some("gomod");
        }
        if self
            .doc
            .lines(usize::MAX)
            .find(|l| !l.trim().is_empty() && !l.trim_start().starts_with('%'))
            .is_some_and(|l| re!(r"(?i)\bmodule\s+\w+\s*\.\s*(?:%|$)").is_match(&l))
        {
            return Some("lprolog");
        }
        Some(if rapid(&line) { "rapid" } else { "modsim3" })
    }

    fn r_language(&self) -> &str {
        if re!(r"(?i)\brebol\b").is_match(&self.doc.joined(50)) {
            return "rebol";
        }
        for line in self.doc.lines(50) {
            if line.trim_start().starts_with('#') {
                return "r";
            }
            if line.trim_start().starts_with("/*") {
                return "rexx";
            }
        }
        self.detector.config.name("filetype_r").unwrap_or("r")
    }

    fn rule_file(&self) -> &'static str {
        let path = self.path.absolute.to_ascii_lowercase();
        if path.contains("/etc/udev/") || path.contains("/lib/udev/") {
            return "udevrules";
        }
        if path.starts_with("/etc/ufw/") {
            return "conf";
        }
        if path.starts_with("/etc/polkit-1/rules.d") || path.contains("/usr/share/polkit-1/rules.d")
        {
            return "javascript";
        }
        if self.doc.facts().is_some_and(|fs| fs.udev_directory(&path)) {
            "udevrules"
        } else {
            "hog"
        }
    }

    fn tex(&self) -> &'static str {
        let first = self.doc.first();
        let format = if let Some(tag) = re!(r"^%&\s*([a-zA-Z]+)").captures(&first) {
            Cow::Owned(tag[1].to_ascii_lowercase().replacen("pdf", "", 1))
        } else {
            if re!(r"(?i)tex/context/.*/.*\.tex").is_match(self.path.absolute) {
                return "context";
            }
            // Each non-comment line in the first 1000 opens a 1001-line
            // window. Merging overlapping windows avoids a quadratic scan.
            let mut through = None;
            for (index, line) in self.doc.lines(2000).enumerate() {
                if index < 1000 && !re!(r"^\s*%\S").is_match(&line) {
                    through = Some(index + 1000);
                }
                if index >= 1000 && through.is_none_or(|last| index > last) {
                    break;
                }
                if through.is_none() {
                    continue;
                }
                if re!(r"(?i)^\s*\\(?:documentclass\b|usepackage\b|begin\{|newcommand\b|renewcommand\b)").is_match(&line) {
                    return "tex";
                }
                if re!(r"(?i)^\s*\\(?:(?:start|setup|stelle|verwende|stel|gebruik|usa|imposta|regle)[a-z]+|usemodule|enablemode|enableregime|setvariables|useencoding|usesymbols|utilisemodule\b)").is_match(&line) {
                    return "context";
                }
            }
            Cow::Borrowed(
                self.detector
                    .config
                    .name("tex_flavor")
                    .unwrap_or("plaintex"),
            )
        };
        match format.as_ref() {
            "plain" | "plaintex" => "plaintex",
            "context" => "context",
            _ => "tex",
        }
    }

    fn verilog(&self) -> &'static str {
        let mut comment = false;
        for line in self.doc.lines(500) {
            let line = line.trim_start();
            if line.starts_with("/*") {
                comment = true;
            }
            if comment {
                if line.contains("*/") {
                    comment = false;
                }
                continue;
            }
            if line.starts_with("//") {
                continue;
            }
            if (line.trim_end().ends_with('.') && !line.contains("/*") && !line.contains("//"))
                || (line.contains("(*") && !re!(r"/[/*].*\(\*").is_match(line))
            {
                return "coq";
            }
            if re!(r";\s*(?:$|/[/*])|^module\s+[a-zA-Z0-9]+\s*\(").is_match(line) {
                return "verilog";
            }
        }
        "v"
    }

    fn xml(&self, dialect: &mut Dialect) -> &'static str {
        for line in self.doc.lines(100) {
            let docbook4 = re!(r"<!DOCTYPE.*DocBook").is_match(&line);
            let lower = line.to_ascii_lowercase();
            if docbook4 || lower.contains(" xmlns=\"http://docbook.org/ns/docbook\"") {
                *dialect = Dialect::DocBook {
                    format: "xml",
                    version: if docbook4 { 4 } else { 5 },
                };
                return "docbk";
            }
            if lower.contains("xmlns:xbl=\"http://www.mozilla.org/xbl\"") {
                return "xbl";
            }
        }
        "xml"
    }
}
