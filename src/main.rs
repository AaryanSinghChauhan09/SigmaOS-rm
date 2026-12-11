#![forbid(unsafe_code)]
use sigmaos_rm::remove;
use std::env;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "--version") {
        println!("Usage: rm [OPTION]... [FILE]...\n\nRemove (unlink) the FILE(s).\n\n  -f, --force           ignore nonexistent files and arguments, never prompt\n  -i                    prompt before every removal\n  -I                    prompt once before removing more than three files,\n                        or when removing recursively; less intrusive than -i\n  -r, -R, --recursive    remove directories and their contents recursively\n  -d, --dir              remove empty directories\n  -v, --verbose          explain what is being done\n      --help        display this help and exit\n      --version     output version information and exit\n\nBy default, rm does not remove directories.  Use --recursive (-r or -R)\nto remove each listed directory and its contents.");
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--version") {
        println!("rm (SigmaOS) 0.1.0");
        return ExitCode::SUCCESS;
    }
    let mut recursive = false;
    let mut force = false;
    let mut files: Vec<String> = Vec::new();
    for a in &args {
        match a.as_str() {
            "-r" | "-R" | "--recursive" => recursive = true,
            "-f" | "--force" => force = true,
            "-d" | "--dir" => {}
            "-i" | "-I" | "-v" | "--verbose" => {}
            s if s.starts_with('-') && s.len() > 1 => {
                // bundled short opts like -rf
                let mut ok = true;
                for c in s[1..].chars() {
                    match c {
                        'r' | 'R' => recursive = true,
                        'f' => force = true,
                        'd' => {}
                        'i' | 'I' | 'v' => {}
                        _ => ok = false,
                    }
                }
                if !ok {
                    eprintln!("rm: invalid option -- '{}'", &s[1..2]);
                    eprintln!("Try 'rm --help' for more information.");
                    return ExitCode::from(1);
                }
            }
            _ => files.push(a.clone()),
        }
    }
    if files.is_empty() {
        eprintln!("rm: missing operand");
        eprintln!("Try 'rm --help' for more information.");
        return ExitCode::from(1);
    }
    let mut status = ExitCode::SUCCESS;
    for f in &files {
        match remove(f, recursive, force) {
            Ok(_) => {}
            Err(e) => {
                if !(force && e.kind() == std::io::ErrorKind::NotFound) {
                    eprintln!("rm: cannot remove '{f}': {e}");
                    status = ExitCode::from(1);
                }
            }
        }
    }
    status
}
