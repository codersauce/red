# Filetypes and available highlighting

The pinned Neovim rules have 870 fixed output names in the audit.
This table shows the bundled Red renderer and optional official packages
from the catalog snapshot. A dash means that option was unavailable.
Run `red language detect PATH` for your installed providers.

| Filetype | Bundled renderer | Optional pack |
| --- | --- | --- |
| c | — | c-language |
| cfg | cfg | — |
| conf | conf | — |
| confini | confini | — |
| cpp | — | cpp-language |
| cs | — | c-sharp-language |
| css | — | css-language |
| diff | diff | — |
| dockerfile | — | dockerfile-language |
| dosini | dosini | — |
| fish | fish | — |
| gitcommit | gitcommit | — |
| gitconfig | gitconfig | — |
| go | — | go-language |
| html | html | html-language |
| java | — | java-language |
| javascript | javascript | — |
| javascriptreact | jsx | — |
| json | json | json-language |
| jsonc | jsonc | json-language |
| kotlin | — | kotlin-language |
| lua | lua | — |
| markdown | markdown | — |
| php | — | php-language |
| ps1 | powershell | powershell-language |
| python | python | — |
| rust | rust | — |
| sh, zsh | bash | — |
| sql | — | sql-language |
| svelte | — | svelte-language |
| swift | — | swift-language |
| tmux | tmux | — |
| toml | toml | — |
| typescript | typescript | — |
| typescriptreact | tsx | — |
| vue | — | vue-language |
| xhtml | — | html-language |
| yaml | yaml | — |
| zig | — | zig-language |

## Recognized without a bundled renderer or a catalog match

These 830 names can still select editing settings and custom grammar
definitions. The list excludes arbitrary preference and callback results.
Installed packages, alias overrides and new catalog entries can change coverage.

8th, a2ps, a65, aap, abap, abaqus, abc, abel, abnf, acedb, ada, ahdl, aidl,
alsaconf, amiga, aml, ampl, ant, antlr4, apache, apachestyle, apkbuild,
applescript, aptconf, arch, arduino, art, asciidoc, asm, asn, aspperl, aspvbs,
asterisk, asteriskvm, astro, asy, atlas, authzed, autohotkey, autoit, automake,
autopkgtest, ave, awk, b, baan, basic, bass, bat, bc, bdf, beancount, bib, bicep,
bicep-params, bindzone, bitbake, blade, blank, blueprint, bp, bpftrace,
brighterscript, brightscript, bsdl, bst, btm, bzl, bzr, c3, cabal, cabalconfig,
cabalproject, cairo, calendar, cangjie, capnp, catalog, cdc, cdl, cdrdaoconf,
cdrtoc, cedar, cel, cf, cfengine, cgdbrc, ch, chaiscript, change, changelog,
chaskell, chatito, chill, chordpro, chuck, cl, clean, clipper, clojure, cmake,
cmakecache, cmod, cmusrc, cobol, coco, codeowners, conaryrecipe, concerto, config,
context, cook, coq, corn, cpon, cqlang, crm, crontab, crystal, csc, csdl, csh, csp,
csv, cterm, cucumber, cuda, cue, cupl, cuplsim, cvs, cvsrc, cweb, cynlib, cynpp,
cypher, d, dafny, dart, datascript, dax, dcd, dcl, deb822sources, debchangelog,
debcontrol, debcopyright, debsources, def, denyhosts, dep3patch, desc, desktop,
dhall, dictconf, dictdconf, dircolors, diva, djot, dnsmasq, docbk, dosbatch, dot,
dracula, dsl, dtd, dtrace, dts, dune, dylan, dylanintr, dylanlid, earthfile, ecd,
edif, editorconfig, eelixir, eiffel, elf, elinks, elixir, elm, elmfilt, elsa,
elvish, env, epuppet, erlang, eruby, esdl, esmtprc, esqlc, esterel, eterm,
euphoria3, execline, exim, expect, exports, factor, falcon, fan, faust, fdcc,
fennel, fetchmail, fga, fgl, firrtl, flix, fluent, foam, focexec, form, forth,
fortran, fpcmake, framescript, freebasic, fsh, fsharp, fstab, func, fusion, fvwm,
fvwm2m4, gdb, gdmo, gdresource, gdscript, gdshader, gedcom, gel, gemtext, gift,
git, gitattributes, gitignore, gitolite, gitrebase, gitsendemail, gkrellmrc, gleam,
glsl, gn, gnash, gnuplot, goaccess, godoc, gomod, gosum, gowork, gp, gpg, gprof,
grads, graphql, gretl, groff, groovy, group, grub, gsp, gtkrc, gyp, hack, haml,
hamster, handlebars, hare, haredoc, haskell, haskellpersistent, haste,
hastepreproc, haxe, hb, hcl, heex, help, hercules, hex, hgcommit, hjson,
hlsplaylist, hog, hollywood, hoon, hostconf, hostsaccess, htmlangular, htmldjango,
htmlm4, httest, http, hurl, hy, hylo, hyprlang, i3config, ibasic, icemenu, icon,
idl, idlang, idris2, indent, info, inform, initng, inittab, inko, ipfilter, ipkg,
ishd, iss, ist, j, jal, jam, janet, javacc, javascript.glimmer, jess, jgraph,
jinja, jjdescription, jovial, jproperties, jq, json5, jsonl, jsonnet, jsp, julia,
just, karel, kconfig, kdl, kerml, kitty, kivy, kix, koka, kos, krl, kscript, kwt,
lace, lalrpop, larch, latte, ld, ldapconf, ldif, lean, ledger, leex, leo, less,
lex, lf, lftp, lhaskell, libao, lidris2, lifelines, lilo, lilypond, limits, liquid,
liquidsoap, lisp, lite, litestep, livebook, llvm, lnk, lnkmap, logcheck,
loginaccess, logindefs, logtalk, lotos, lout, lpc, lprolog, lsl, lss, luau, lynx,
lyrics, m17ndb, m3build, m3quake, m4, mail, mailaliases, mailcap, make, mallard,
manconf, map, maple, masm, mason, master, matlab, maxima, mbsync, mediawiki, mel,
mermaid, meson, messages, mf, mgl, mgp, mib, mix, mlir, mma, mmix, mmp, modconf,
modsim3, modula2, modula3, mojo, monk, moo, moonscript, move, mp, mplayerconf,
mrxvtrc, msidl, msmessages, msmtp, msql, mss, mupad, murphi, mush, mustache,
muttrc, mysql, n1ql, named, nanorc, nasm, natural, ncf, neomuttlog, neomuttrc,
neon, netlinx, netrc, nginx, nickel, nim, ninja, nix, norg, nq, nqc, nroff, nsis,
ntriples, nu, numbat, obj, objc, objcpp, objdump, objectscript,
objectscript_routine, obse, ocaml, occam, octave, odin, omnimark, ondir, opam,
opencl, openroad, openscad, openvpn, opl, ora, org, pacmanlog, pamconf, pamenv,
pandoc, papp, pascal, passwd, pbtxt, pccts, pcmk, pdf, pem, perl, pf, pfmain, pike,
pilrc, pine, pinfo, pkl, plaintex, pli, plm, plp, plsql, po, pod, poefilter, poke,
pony, postscr, pov, povini, ppd, ppwiz, pq, prescribe, prisma, privoxy, proc,
procmail, progress, prolog, promela, proto, protocols, prql, ps1xml, psf, psl,
ptcap, ptx, pug, puppet, purescript, purifylog, pymanifest, pyret, pyrex, qb64, ql,
qml, qmldir, quake, quarto, query, quickbms, r, racc, racket, radiance, raku, raml,
rapid, rasi, ratpoison, razor, rbs, rc, rcs, rcslog, readline, rebol, redif,
registry, rego, remind, requirements, rescript, resolv, reva, rexx, rhelp, rib,
rmd, rnc, rng, rnoweb, robot, robots, roc, ron, routeros, rpcgen, rpgle, rpl, rrst,
rst, rtf, ruby, sage, salt, samba, sas, sass, sather, sbt, scala, scdoc, scheme,
scilab, screen, scss, sd, sdc, sdl, sed, sendpr, sensors, services, setserial,
sexplib, sgml, sgmldecl, sgmllnx, shaderslang, sicad, sieve, sil, sile, simula,
sinda, sindacmp, sisu, skhd, skill, slang, slice, slint, slpconf, slpreg, slpspi,
slrnrc, slrnsc, sm, smali, smarty, smcl, smil, smith, smithy, sml, snakemake,
snnsnet, snnspat, snnsres, snobol4, solidity, solution, soy, spajson, sparql, spec,
specman, spice, spup, spyce, sqlj, sqr, squid, squirrel, srec, srt, ssa, sshconfig,
sshdconfig, st, starlark, stata, stp, strace, structurizr, stylus, sudoers,
supercollider, superhtml, surface, svg, svn, sway, swayconfig, swiftgyb, swig,
syndaout, sysctl, sysml, systemd, systemverilog, tablegen, tads, tags, tak, takcmp,
takout, tal, taskdata, taskedit, tcl, tcsh, teal, templ, template, tera, teraterm,
terminfo, terraform, terraform-vars, tex, texinfo, texmf, text, tf, thrift, tiasm,
tidy, tiger, tilde, tiltfile, tla, tli, tpp, trace32, trasys, treetop, trig,
trustees, tsalt, tsscl, tssgm, tssop, tsv, turtle, tutor, twig, typescript.glimmer,
typespec, typst, uc, uci, udevconf, udevperm, udevrules, uil, ungrammar, unison,
updatedb, upstart, upstreamdat, upstreaminstalllog, upstreamlog, urlshortcut, usd,
usserverlog, usw2kagtlog, v, vala, valgrind, vb, vdf, vdmpp, vdmrt, vdmsl, vento,
vera, verilog, verilogams, vgrindefs, vhdl, vhs, vim, viminfo, virata, vmasm,
voscm, vrml, vroom, vsejcl, wat, wdl, web, webmacro, wget, wget2, wgsl, winbatch,
wit, wks, wml, wsh, wsml, wvdial, xbl, xcompose, xdefaults, xf86conf, xinetd, xkb,
xmath, xml, xmodmap, xpm, xpm2, xquery, xs, xsd, xslt, xxd, yacc, yang, yara, yuck,
z8a, zathurarc, ziggy, ziggy_schema, zimbu, zimbutempl, zserio

Rebuild this inventory using the [import instructions](../../scripts/filetype/README.md).
