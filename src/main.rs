// SPDX-License-Identifier: GPL-3.0-or-later
//! CLI for the SigmaOS `rm` port — faithful to GNU coreutils rm:
//! getopt_long "dfirvIR" (permuting, unique-prefix long options),
//! --interactive[=WHEN] argmatch, --preserve-root[=all],
//! --no-preserve-root abbreviation rejection, -I prompt-once,
//! diagnose_leading_hyphen hint, verbatim argv[0] diagnostics,
//! GNU-exact --help/--version with translation-note splice.
#![forbid(unsafe_code)]

use sigmaos_rm::{lc_messages_is_en, rm_run, yesno, RmOpts, Rmi};
use std::env;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::process::ExitCode;

fn prog() -> Vec<u8> {
    env::args_os()
        .next()
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_else(|| b"rm".to_vec())
}

fn stderr_write(bytes: &[u8]) {
    let mut e = std::io::stderr().lock();
    let _ = e.write_all(bytes);
}

fn stdout_write(bytes: &[u8]) {
    let mut o = std::io::stdout().lock();
    let _ = o.write_all(bytes);
    let _ = o.flush();
}

/// emit_try_help(): "Try 'prog --help' for more information."
/// (gnulib emit_try_help has NO program-name prefix on this line).
fn emit_try_help(prog: &[u8]) {
    let mut m = b"Try '".to_vec();
    m.extend_from_slice(prog);
    m.extend_from_slice(b" --help' for more information.\n");
    stderr_write(&m);
}

/// error(0,0,"missing operand") + usage(EXIT_FAILURE).
fn missing_operand(prog: &[u8]) -> ! {
    let mut m = prog.to_vec();
    m.extend_from_slice(b": missing operand\n");
    stderr_write(&m);
    emit_try_help(prog);
    std::process::exit(1);
}

fn die_msg(prog: &[u8], msg: &[u8]) -> ! {
    let mut m = prog.to_vec();
    m.extend_from_slice(b": ");
    m.extend_from_slice(msg);
    m.push(b'\n');
    stderr_write(&m);
    std::process::exit(1);
}

/// Long options table (order matters for argmatch/ambiguity only
/// via names; getopt matches by name).
struct LongOpt {
    name: &'static str,
    has_arg: HasArg,
    /// pseudo short option value (CHAR_MAX+1 based, like rm.c enum).
    code: i32,
}

#[derive(Clone, Copy, PartialEq)]
enum HasArg {
    No,
    Optional,
}

const INTERACTIVE_OPTION: i32 = i32::MAX - 5; // CHAR_MAX+1 base
const ONE_FILE_SYSTEM: i32 = i32::MAX - 4;
const NO_PRESERVE_ROOT: i32 = i32::MAX - 3;
const PRESERVE_ROOT: i32 = i32::MAX - 2;
const PRESUME_INPUT_TTY: i32 = i32::MAX - 1;

const LONGS: &[LongOpt] = &[
    LongOpt {
        name: "force",
        has_arg: HasArg::No,
        code: b'f' as i32,
    },
    LongOpt {
        name: "interactive",
        has_arg: HasArg::Optional,
        code: INTERACTIVE_OPTION,
    },
    LongOpt {
        name: "one-file-system",
        has_arg: HasArg::No,
        code: ONE_FILE_SYSTEM,
    },
    LongOpt {
        name: "no-preserve-root",
        has_arg: HasArg::No,
        code: NO_PRESERVE_ROOT,
    },
    LongOpt {
        name: "preserve-root",
        has_arg: HasArg::Optional,
        code: PRESERVE_ROOT,
    },
    LongOpt {
        name: "-presume-input-tty",
        has_arg: HasArg::No,
        code: PRESUME_INPUT_TTY,
    },
    LongOpt {
        name: "recursive",
        has_arg: HasArg::No,
        code: b'r' as i32,
    },
    LongOpt {
        name: "dir",
        has_arg: HasArg::No,
        code: b'd' as i32,
    },
    LongOpt {
        name: "verbose",
        has_arg: HasArg::No,
        code: b'v' as i32,
    },
    LongOpt {
        name: "help",
        has_arg: HasArg::No,
        code: i32::MAX - 10,
    }, // GETOPT_HELP
    LongOpt {
        name: "version",
        has_arg: HasArg::No,
        code: i32::MAX - 9,
    },
];

// Separate help/version handling like other ports: match by name
// before generic dispatch.

/// Unique-prefix long-option matcher with glibc equivalence:
/// all matches must share val+has_arg else ambiguous.
fn match_long(name: &[u8]) -> Result<Option<&'static LongOpt>, Vec<u8>> {
    let mut exact: Option<&'static LongOpt> = None;
    let mut matches: Vec<&'static LongOpt> = Vec::new();
    for o in LONGS {
        if o.name.as_bytes() == name {
            exact = Some(o);
            break;
        }
        if o.name.as_bytes().starts_with(name) && !name.is_empty() {
            matches.push(o);
        }
    }
    if let Some(o) = exact {
        return Ok(Some(o));
    }
    if matches.is_empty() {
        return Ok(None);
    }
    // glibc: ambiguous only if differing (val,has_arg); same → first.
    let first = matches[0];
    if matches
        .iter()
        .all(|m| m.code == first.code && m.has_arg == first.has_arg)
    {
        return Ok(Some(first));
    }
    Err(name.to_vec())
}

fn main() -> ExitCode {
    let prog = prog();
    let argv: Vec<Vec<u8>> = env::args_os()
        .skip(1)
        .map(|s| s.as_bytes().to_vec())
        .collect();

    let mut ctx = ParseCtx::new();
    let mut operands: Vec<Vec<u8>> = Vec::new();

    // getopt_long "dfirvIR", permuting.
    let mut i = 0;
    let mut end_opts = false;
    'outer: while i < argv.len() {
        let arg = &argv[i];
        if end_opts || arg.is_empty() || arg[0] != b'-' || arg.len() == 1 {
            // non-option operand (or lone "-")
            operands.push(arg.clone());
            i += 1;
            continue;
        }
        if arg == b"--" {
            end_opts = true;
            i += 1;
            continue;
        }
        if arg.starts_with(b"--") {
            // long option
            let body = &arg[2..];
            let (name, inline_arg) = match body.iter().position(|&b| b == b'=') {
                Some(p) => (&body[..p], Some(body[p + 1..].to_vec())),
                None => (body, None),
            };
            match match_long(name) {
                Err(_) => {
                    // ambiguous
                    let mut m = prog.clone();
                    m.extend_from_slice(b": option '");
                    m.extend_from_slice(arg);
                    m.extend_from_slice(b"' is ambiguous\n");
                    stderr_write(&m);
                    emit_try_help(&prog);
                    return ExitCode::from(1);
                }
                Ok(None) => {
                    let mut m = prog.clone();
                    m.extend_from_slice(b": unrecognized option '");
                    m.extend_from_slice(arg);
                    m.extend_from_slice(b"'\n");
                    stderr_write(&m);
                    emit_try_help(&prog);
                    diagnose_leading_hyphen(&prog, &argv);
                    return ExitCode::from(1);
                }
                Ok(Some(o)) => {
                    // help/version handled by name (codes i32::MAX/-0 hack
                    // is fragile — dispatch on name instead).
                    if o.name == "help" {
                        if inline_arg.is_some() {
                            let mut m = prog.clone();
                            m.extend_from_slice(b": option '--help' doesn't allow an argument\n");
                            stderr_write(&m);
                            emit_try_help(&prog);
                            return ExitCode::from(1);
                        }
                        usage_success(&prog);
                    }
                    if o.name == "version" {
                        if inline_arg.is_some() {
                            let mut m = prog.clone();
                            m.extend_from_slice(
                                b": option '--version' doesn't allow an argument\n",
                            );
                            stderr_write(&m);
                            emit_try_help(&prog);
                            return ExitCode::from(1);
                        }
                        stdout_write(&version_text());
                        return ExitCode::SUCCESS;
                    }
                    let optarg: Option<Vec<u8>> = match o.has_arg {
                        HasArg::No => {
                            if inline_arg.is_some() {
                                let mut m = prog.clone();
                                m.extend_from_slice(b": option '--");
                                m.extend_from_slice(o.name.as_bytes());
                                m.extend_from_slice(b"' doesn't allow an argument\n");
                                stderr_write(&m);
                                emit_try_help(&prog);
                                return ExitCode::from(1);
                            }
                            None
                        }
                        HasArg::Optional => inline_arg,
                    };
                    apply_long(&prog, o, optarg, &argv, i, &mut ctx);
                    i += 1;
                    continue 'outer;
                }
            }
        }
        // short options: "dfirvIR" — each is a flag, no args.
        let body = &arg[1..];
        let mut j = 0;
        while j < body.len() {
            let c = body[j];
            match c {
                b'd' => ctx.x.remove_empty_directories = true,
                b'f' => {
                    ctx.x.interactive = Rmi::Never;
                    ctx.x.ignore_missing_files = true;
                    ctx.prompt_once = false;
                }
                b'i' => {
                    ctx.x.interactive = Rmi::Always;
                    ctx.x.ignore_missing_files = false;
                    ctx.prompt_once = false;
                }
                b'I' => {
                    ctx.x.interactive = Rmi::Sometimes;
                    ctx.x.ignore_missing_files = false;
                    ctx.prompt_once = true;
                }
                b'r' | b'R' => ctx.x.recursive = true,
                b'v' => ctx.x.verbose = true,
                _ => {
                    let mut m = prog.clone();
                    m.extend_from_slice(b": invalid option -- '");
                    m.push(c);
                    m.extend_from_slice(b"'\n");
                    stderr_write(&m);
                    diagnose_leading_hyphen(&prog, &argv);
                    emit_try_help(&prog);
                    return ExitCode::from(1);
                }
            }
            j += 1;
        }
        i += 1;
    }

    if operands.is_empty() {
        if ctx.x.ignore_missing_files {
            return ExitCode::SUCCESS;
        }
        missing_operand(&prog);
    }

    let mut x = ctx.x;
    if x.recursive && ctx.preserve_root {
        // get_root_dev_ino: lstat("/")
        match sigmaos_rm::lstat_pub(b"/") {
            Ok((dev, ino)) => x.root_dev_ino = Some((dev, ino)),
            Err(e) => {
                let mut m = prog.clone();
                m.extend_from_slice(b": failed to get attributes of ");
                m.extend_from_slice(&sigmaos_rm::quoteaf(b"/"));
                m.extend_from_slice(b": ");
                m.extend_from_slice(&sigmaos_rm::errno_str(e));
                m.push(b'\n');
                stderr_write(&m);
                return ExitCode::from(1);
            }
        }
    }

    let n_files = operands.len() as u64;
    if ctx.prompt_once && (x.recursive || n_files > 3) {
        let mut m = prog.clone();
        m.extend_from_slice(b": remove ");
        m.extend_from_slice(n_files.to_string().as_bytes());
        if x.recursive {
            if n_files == 1 {
                m.extend_from_slice(b" argument recursively? ");
            } else {
                m.extend_from_slice(b" arguments recursively? ");
            }
        } else if n_files == 1 {
            m.extend_from_slice(b" argument? ");
        } else {
            m.extend_from_slice(b" arguments? ");
        }
        stderr_write(&m);
        if !yesno() {
            return ExitCode::SUCCESS;
        }
    }

    let rc = rm_run(&prog, &operands, &x);
    ExitCode::from(rc as u8)
}

/// Mutable option-parse state threaded through apply_long.
struct ParseCtx {
    x: RmOpts,
    preserve_root: bool,
    prompt_once: bool,
}

impl ParseCtx {
    fn new() -> Self {
        ParseCtx {
            x: RmOpts::new(),
            preserve_root: true,
            prompt_once: false,
        }
    }
}

/// Apply a matched long option (non-help/version).
fn apply_long(
    prog: &[u8],
    o: &LongOpt,
    optarg: Option<Vec<u8>>,
    argv: &[Vec<u8>],
    optind: usize,
    ctx: &mut ParseCtx,
) {
    let x = &mut ctx.x;
    match o.name {
        "force" => {
            x.interactive = Rmi::Never;
            x.ignore_missing_files = true;
            ctx.prompt_once = false;
        }
        "interactive" => {
            let i = match &optarg {
                None => InteractiveKind::Always,
                Some(a) => match argmatch_interactive(a) {
                    Ok(k) => k,
                    Err(problem) => argmatch_fail(prog, a, problem),
                },
            };
            match i {
                InteractiveKind::Never => {
                    x.interactive = Rmi::Never;
                    ctx.prompt_once = false;
                }
                InteractiveKind::Once => {
                    x.interactive = Rmi::Sometimes;
                    x.ignore_missing_files = false;
                    ctx.prompt_once = true;
                }
                InteractiveKind::Always => {
                    x.interactive = Rmi::Always;
                    x.ignore_missing_files = false;
                    ctx.prompt_once = false;
                }
            }
        }
        "one-file-system" => x.one_file_system = true,
        "no-preserve-root" => {
            // Must not be abbreviated: argv[optind] holds the typed text.
            if argv[optind] != b"--no-preserve-root" {
                die_msg(
                    prog,
                    b"you may not abbreviate the --no-preserve-root option",
                );
            }
            ctx.preserve_root = false;
        }
        "preserve-root" => {
            if let Some(a) = &optarg {
                if a == b"all" {
                    x.preserve_all_root = true;
                } else {
                    // "unrecognized --preserve-root argument: %s" (quoteaf)
                    let mut m = prog.to_vec();
                    m.extend_from_slice(b": unrecognized --preserve-root argument: ");
                    m.extend_from_slice(&sigmaos_rm::quoteaf(a));
                    m.push(b'\n');
                    stderr_write(&m);
                    std::process::exit(1);
                }
            }
            ctx.preserve_root = true;
        }
        "-presume-input-tty" => x.stdin_tty = true,
        "recursive" => x.recursive = true,
        "dir" => x.remove_empty_directories = true,
        "verbose" => x.verbose = true,
        _ => unreachable!(),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum InteractiveKind {
    Never,
    Once,
    Always,
}

/// interactive_args/interactive_types argmatch:
/// never,no,none → Never; once → Once; always,yes → Always.
/// Prefix matching; synonyms collapse; returns Err(-1 invalid /
/// -2 ambiguous) like argmatch.
fn argmatch_interactive(arg: &[u8]) -> Result<InteractiveKind, i32> {
    const ARGS: &[(&[u8], InteractiveKind)] = &[
        (b"never", InteractiveKind::Never),
        (b"no", InteractiveKind::Never),
        (b"none", InteractiveKind::Never),
        (b"once", InteractiveKind::Once),
        (b"always", InteractiveKind::Always),
        (b"yes", InteractiveKind::Always),
    ];
    // exact match wins
    for (name, kind) in ARGS {
        if *name == arg {
            return Ok(*kind);
        }
    }
    let mut match_kind: Option<InteractiveKind> = None;
    let mut ambiguous = false;
    for (name, kind) in ARGS {
        if name.starts_with(arg) {
            match match_kind {
                None => match_kind = Some(*kind),
                Some(k) if k != *kind => ambiguous = true,
                _ => {}
            }
        }
    }
    if ambiguous {
        Err(-2)
    } else if let Some(k) = match_kind {
        Ok(k)
    } else {
        Err(-1)
    }
}

/// argmatch_invalid + argmatch_valid + usage failure.
fn argmatch_fail(prog: &[u8], value: &[u8], problem: i32) -> ! {
    let mut m = prog.to_vec();
    m.extend_from_slice(b": ");
    if problem == -1 {
        m.extend_from_slice(b"invalid argument ");
    } else {
        m.extend_from_slice(b"ambiguous argument ");
    }
    m.extend_from_slice(&sigmaos_rm::quote_locale(value));
    m.extend_from_slice(b" for ");
    m.extend_from_slice(&sigmaos_rm::quote_locale(b"--interactive"));
    m.push(b'\n');
    stderr_write(&m);
    // argmatch_valid: "Valid arguments are:\n  - 'never', 'no', 'none'\n ..."
    let mut v = b"Valid arguments are:".to_vec();
    v.push(b'\n');
    v.extend_from_slice(b"  - ");
    v.extend_from_slice(&sigmaos_rm::quote_locale(b"never"));
    v.extend_from_slice(b", ");
    v.extend_from_slice(&sigmaos_rm::quote_locale(b"no"));
    v.extend_from_slice(b", ");
    v.extend_from_slice(&sigmaos_rm::quote_locale(b"none"));
    v.push(b'\n');
    v.extend_from_slice(b"  - ");
    v.extend_from_slice(&sigmaos_rm::quote_locale(b"once"));
    v.push(b'\n');
    v.extend_from_slice(b"  - ");
    v.extend_from_slice(&sigmaos_rm::quote_locale(b"always"));
    v.extend_from_slice(b", ");
    v.extend_from_slice(&sigmaos_rm::quote_locale(b"yes"));
    v.push(b'\n');
    stderr_write(&v);
    emit_try_help(prog);
    std::process::exit(1);
}

/// diagnose_leading_hyphen(): hint when an operand looks like an
/// option but exists on disk.
fn diagnose_leading_hyphen(prog: &[u8], argv: &[Vec<u8>]) {
    // GNU iterates argv[1..argc] of the FULL argv; our `argv` is
    // already args-only, so iterate all of it.
    for arg in argv.iter() {
        if arg.len() > 1 && arg[0] == b'-' && sigmaos_rm::lstat_pub(arg).is_ok() {
            let mut m = b"Try '".to_vec();
            m.extend_from_slice(prog);
            m.extend_from_slice(b" ./");
            m.extend_from_slice(&sigmaos_rm::quote_shell(arg));
            m.extend_from_slice(b"' to remove the file ");
            m.extend_from_slice(&sigmaos_rm::quoteaf(arg));
            m.extend_from_slice(b".\n");
            stderr_write(&m);
            return;
        }
    }
}

/// usage(EXIT_SUCCESS): GNU rm --help text.
fn usage_success(prog: &[u8]) -> ! {
    let p = String::from_utf8_lossy(prog);
    let help = format!(
        concat!(
            "Usage: {p} [OPTION]... [FILE]...\n",
            "Remove (unlink) the FILE(s).\n",
            "\n",
            "  -f, --force           ignore nonexistent files and arguments, never prompt\n",
            "  -i                    prompt before every removal\n",
            "  -I                    prompt once before removing more than three files, or\n",
            "                          when removing recursively; less intrusive than -i,\n",
            "                          while still giving protection against most mistakes\n",
            "      --interactive[=WHEN]  prompt according to WHEN: never, once (-I), or\n",
            "                          always (-i); without WHEN, prompt always\n",
            "      --one-file-system  when removing a hierarchy recursively, skip any\n",
            "                          directory that is on a file system different from\n",
            "                          that of the corresponding command line argument\n",
            "      --no-preserve-root  do not treat '/' specially\n",
            "      --preserve-root[=all]  do not remove '/' (default);\n",
            "                              with 'all', reject any command line argument\n",
            "                              on a separate device from its parent\n",
            "  -r, -R, --recursive   remove directories and their contents recursively\n",
            "  -d, --dir             remove empty directories\n",
            "  -v, --verbose         explain what is being done\n",
            "      --help        display this help and exit\n",
            "      --version     output version information and exit\n",
            "\n",
            "By default, rm does not remove directories.  Use the --recursive (-r or -R)\n",
            "option to remove each listed directory, too, along with all of its contents.\n",
            "\n",
            "To remove a file whose name starts with a '-', for example '-foo',\n",
            "use one of these commands:\n",
            "  {p} -- -foo\n",
            "\n",
            "  {p} ./-foo\n",
            "\n",
            "Note that if you use rm to remove a file, it might be possible to recover\n",
            "some of its contents, given sufficient expertise and/or time.  For greater\n",
            "assurance that the contents are truly unrecoverable, consider using shred(1).\n",
            "\n",
            "GNU coreutils online help: <https://www.gnu.org/software/coreutils/>\n"
        ),
        p = p
    );
    let mut out = help.into_bytes();
    if !lc_messages_is_en() {
        out.extend_from_slice(
            b"Report any translation bugs to <https://translationproject.org/team/>\n",
        );
    }
    out.extend_from_slice(b"Full documentation <https://www.gnu.org/software/coreutils/rm>\n");
    out.extend_from_slice(b"or available locally via: info '(coreutils) rm invocation'\n");
    stdout_write(&out);
    std::process::exit(0);
}

/// version_text(): AUTHORS proper_name list (ASCII; no UTF-8 names
/// in rm's author list).
fn version_text() -> Vec<u8> {
    b"rm (GNU coreutils) 9.4\n\
Copyright (C) 2023 Free Software Foundation, Inc.\n\
License GPLv3+: GNU GPL version 3 or later <https://gnu.org/licenses/gpl.html>.\n\
This is free software: you are free to change and redistribute it.\n\
There is NO WARRANTY, to the extent permitted by law.\n\
\n\
Written by Paul Rubin, David MacKenzie, Richard M. Stallman,\n\
and Jim Meyering.\n"
        .to_vec()
}
