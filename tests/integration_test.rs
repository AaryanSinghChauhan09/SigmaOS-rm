// SPDX-License-Identifier: GPL-3.0-or-later
//! Integration tests for the SigmaOS rm port — unit-level behavior
//! plus a binary-level differential matrix against the system rm
//! (GNU coreutils 9.4) with argv[0]-normalized invocation.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sigrm-test-{}-{}", std::process::id(), tag));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// Run the built rm binary directly (argv[0] = exe path; tests that
/// need GNU-identical argv[0] use the binary_differential_matrix).
fn run_rm(args: &[&str], cwd: &Path, stdin: &str) -> (i32, String, String) {
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_rm"));
    let out = Command::new(&exe)
        .args(args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            use std::io::Write;
            c.stdin.as_mut().unwrap().write_all(stdin.as_bytes())?;
            c.wait_with_output()
        })
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn removes_file() {
    let d = tmpdir("file");
    let f = d.join("f");
    fs::write(&f, b"x").unwrap();
    let (rc, _, _) = run_rm(&[f.to_str().unwrap()], &d, "");
    assert_eq!(rc, 0);
    assert!(!f.exists());
}

#[test]
fn dir_without_recursive_fails() {
    let d = tmpdir("dir");
    let sub = d.join("sub");
    fs::create_dir_all(&sub).unwrap();
    let (rc, _, err) = run_rm(&[sub.to_str().unwrap()], &d, "");
    assert_eq!(rc, 1);
    assert!(err.contains("Is a directory"));
    assert!(sub.exists());
}

#[test]
fn recursive_removes_tree() {
    let d = tmpdir("tree");
    let t = d.join("t");
    fs::create_dir_all(t.join("a/b")).unwrap();
    fs::write(t.join("a/b/f"), b"x").unwrap();
    fs::write(t.join("top"), b"y").unwrap();
    let (rc, out, _) = run_rm(&["-rv", t.to_str().unwrap()], &d, "");
    assert_eq!(rc, 0);
    assert!(!t.exists());
    assert!(out.contains("removed directory"));
}

#[test]
fn missing_file_errors() {
    let d = tmpdir("missing");
    let (rc, _, err) = run_rm(&["nope"], &d, "");
    assert_eq!(rc, 1);
    assert!(err.contains("cannot remove"));
}

#[test]
fn force_suppresses_missing() {
    let d = tmpdir("force");
    let (rc, out, err) = run_rm(&["-f", "nope"], &d, "");
    assert_eq!(rc, 0);
    assert!(out.is_empty() && err.is_empty());
}

#[test]
fn interactive_decline_keeps_file() {
    let d = tmpdir("interactive");
    let f = d.join("f");
    fs::write(&f, b"x").unwrap();
    let (rc, _, _) = run_rm(&["-i", f.to_str().unwrap()], &d, "n\n");
    assert_eq!(rc, 0);
    assert!(f.exists());
}

#[test]
fn empty_operand_is_missing_operand() {
    let d = tmpdir("operand");
    let (rc, _, err) = run_rm(&[], &d, "");
    assert_eq!(rc, 1);
    assert!(err.contains("missing operand"));
}

#[test]
fn preserve_root_refuses() {
    // rm -r --preserve-root / must refuse without touching anything.
    let d = tmpdir("preserve");
    let (rc, _, err) = run_rm(&["-r", "--preserve-root", "/"], &d, "");
    assert_eq!(rc, 1);
    assert!(err.contains("it is dangerous to operate recursively"));
    assert!(Path::new("/").exists());
}

#[test]
fn dot_operand_refused() {
    let d = tmpdir("dot");
    let (rc, _, err) = run_rm(&["-r", "."], &d, "");
    assert_eq!(rc, 1);
    assert!(err.contains("refusing to remove"));
}

/// Binary-level differential matrix vs GNU rm. Each case builds an
/// identical fixture under two dirs, runs GNU (/usr/bin/rm) and the
/// SigmaOS binary via argv[0]-normalized symlinks named "rm", and
/// compares stdout/stderr/exit plus the resulting tree.
#[test]
fn binary_differential_matrix() {
    let gnu = PathBuf::from("/usr/bin/rm");
    if !gnu.exists() {
        eprintln!("skipping: /usr/bin/rm not present");
        return;
    }
    let so = PathBuf::from(env!("CARGO_BIN_EXE_rm"));
    let base = tmpdir("diff");
    let shim_g = base.join("gn");
    let shim_s = base.join("so");
    fs::create_dir_all(&shim_g).unwrap();
    fs::create_dir_all(&shim_s).unwrap();
    std::os::unix::fs::symlink(&gnu, shim_g.join("rm")).unwrap();
    std::os::unix::fs::symlink(&so, shim_s.join("rm")).unwrap();

    // (name, setup commands run inside case dir, args, stdin)
    let cases: &[(&str, &str, &[&str], &str)] = &[
        ("plain", "touch f1 f2", &["f1", "f2"], ""),
        ("verbose", "touch f", &["-v", "f"], ""),
        (
            "recursive",
            "mkdir -p d/s; touch d/a d/s/b",
            &["-r", "d"],
            "",
        ),
        (
            "recursive-v",
            "mkdir -p d/s; touch d/a d/s/b",
            &["-rv", "d"],
            "",
        ),
        ("dir-no-r", "mkdir d", &["d"], ""),
        ("dir-d", "mkdir d", &["-d", "d"], ""),
        (
            "dir-d-nonempty",
            "mkdir -p d/e; touch d/e/f",
            &["-d", "d"],
            "",
        ),
        ("missing", "touch f", &["nope"], ""),
        ("force-missing", "touch f", &["-f", "nope"], ""),
        ("no-operand", "true", &[], ""),
        ("bad-option", "touch f", &["--bogus", "f"], ""),
        ("dashdash", "touch -- -x", &["--", "-x"], ""),
        (
            "interactive-bad",
            "touch f",
            &["--interactive=bogus", "f"],
            "",
        ),
        ("interactive-empty", "touch f", &["--interactive=", "f"], ""),
        (
            "interactive-prefix",
            "touch f",
            &["--interactive=n", "f"],
            "",
        ),
        (
            "interactive-always",
            "touch f",
            &["--interactive=al", "f"],
            "y\n",
        ),
        (
            "interactive-yes",
            "touch f",
            &["--interactive=yes", "f"],
            "y\n",
        ),
        (
            "interactive-never",
            "touch f",
            &["--interactive=never", "f"],
            "n\n",
        ),
        (
            "interactive-once",
            "touch f",
            &["--interactive=once", "f"],
            "y\n",
        ),
        (
            "interactive-bare",
            "touch f",
            &["--interactive", "f"],
            "y\n",
        ),
        ("short-i-yes", "touch f", &["-i", "f"], "y\n"),
        ("short-i-no", "touch f", &["-i", "f"], "n\n"),
        ("prompt-once-4", "touch f1 f2 f3 f4", &["-I"], "y\n"),
        ("prompt-once-3", "touch f1 f2 f3", &["-I"], ""),
        (
            "prompt-once-r",
            "mkdir -p d/e; touch d/e/f d/g",
            &["-Ir", "d"],
            "y\n",
        ),
        ("dotdot", "mkdir d", &["d/.."], ""),
        ("dot", "true", &["-r", "."], ""),
        (
            "trailing-slash",
            "mkdir -p d/e; touch d/e/f",
            &["-r", "d/"],
            "",
        ),
        (
            "double-slash",
            "mkdir -p d/e; touch d/e/f",
            &["-r", "d//"],
            "",
        ),
        (
            "nested",
            "mkdir -p a/b/c; touch a/b/c/f a/b/g",
            &["-r", "a"],
            "",
        ),
        ("symlink", "ln -s nowhere sl", &["sl"], ""),
        ("symlink-v", "ln -s nowhere sl", &["-v", "sl"], ""),
        ("symlink-dir-r", "mkdir d; ln -s d sl", &["-r", "sl"], ""),
        (
            "symlink-dir-slash",
            "mkdir d; touch d/x; ln -s d sl",
            &["-rv", "sl/"],
            "",
        ),
        ("preserve-root", "true", &["-r", "--preserve-root", "/"], ""),
        ("no-preserve-abbrev", "mkdir d", &["--no-preserve", "d"], ""),
        ("no-preserve-p", "mkdir d", &["--no-p", "d"], ""),
        ("preserve-all", "mkdir d", &["--preserve=all", "d"], ""),
        ("preserve-bad", "mkdir d", &["--preserve=foo", "d"], ""),
        (
            "one-file-system",
            "mkdir -p a/b; touch a/b/f",
            &["-r", "--one-file-system", "a"],
            "",
        ),
        (
            "unreadable",
            "mkdir -p d/e; chmod 000 d/e",
            &["-r", "d"],
            "",
        ),
        (
            "unreadable-f",
            "mkdir -p d/e; chmod 000 d/e",
            &["-rf", "d"],
            "",
        ),
        (
            "interactive-tree-y",
            "mkdir -p d/e; touch d/e/f d/g",
            &["-ri", "d"],
            "y\ny\ny\ny\n",
        ),
        (
            "interactive-tree-n",
            "mkdir -p d/e; touch d/e/f d/g",
            &["-ri", "d"],
            "n\n",
        ),
        (
            "interactive-tree-mixed",
            "mkdir -p d/e; touch d/e/f d/g",
            &["-ri", "d"],
            "y\nn\n",
        ),
        (
            "interactive-empty-stdin",
            "mkdir -p d/e; touch d/e/f d/g",
            &["-ri", "d"],
            "",
        ),
        ("dir-d-interactive", "mkdir d", &["-id", "d"], "y\n"),
        ("force-then-i", "touch f", &["-f", "-i", "f"], "y\n"),
        ("i-then-f", "touch f", &["-i", "-f", "f"], "n\n"),
        ("help-eq", "touch f", &["--help=x"], ""),
        ("version-eq", "touch f", &["--version=x"], ""),
        (
            "presume-tty",
            "touch f",
            &["--presume-input-tty", "-i", "f"],
            "y\n",
        ),
        (
            "interactive-separate",
            "touch f",
            &["--interactive", "always", "f"],
            "y\n",
        ),
        ("long-eq-arg", "touch f", &["--recursive=x", "f"], ""),
        (
            "multi-operands",
            "mkdir -p d1 d2; touch d1/a d2/b",
            &["-rv", "d1", "d2"],
            "",
        ),
        ("missing-then-file", "touch f", &["nonexist", "f"], ""),
        ("verbose-missing", "touch f", &["-v", "nonexist", "f"], ""),
        ("file-then-missing", "touch f", &["f", "nonexist"], ""),
        ("empty-name", "touch f", &[""], ""),
        ("dotfile", "touch .hidden", &["-v", ".hidden"], ""),
        ("space-name", "touch \"a b\"", &["-v", "a b"], ""),
        ("perm-444-i", "touch f; chmod 444 f", &["-i", "f"], "y\n"),
        ("perm-444-v", "touch f; chmod 444 f", &["-v", "f"], ""),
        (
            "d-dash-r",
            "mkdir -p d/e; touch d/e/f d/g",
            &["-d", "-r", "d"],
            "",
        ),
        ("R-capital", "mkdir -p d/e; touch d/e/f", &["-R", "d"], ""),
        ("rv-combined", "mkdir d; touch d/f", &["-Rv", "d"], ""),
        (
            "deep",
            "mkdir -p d/e/f/g/h; touch d/e/f/g/h/x",
            &["-r", "d"],
            "",
        ),
        (
            "operand-dot-slash",
            "mkdir -p d/e; touch d/e/f",
            &["-r", "d/."],
            "",
        ),
        (
            "operand-dotdot-in",
            "mkdir -p d/e; touch d/e/f",
            &["-r", "d/.."],
            "",
        ),
    ];

    let mut failures = Vec::new();
    for (name, setup, args, stdin) in cases {
        let mut results = Vec::new();
        for side in ["gn", "so"] {
            let dir = base.join(format!("case-{}-{}", name, side));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            run_shell(&dir, setup);
            let shim = shim_g.join("rm");
            let shim = if side == "so" {
                shim_s.join("rm")
            } else {
                shim
            };
            let out = Command::new(&shim)
                .args(*args)
                .current_dir(&dir)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .and_then(|mut c| {
                    use std::io::Write;
                    c.stdin.as_mut().unwrap().write_all(stdin.as_bytes())?;
                    c.wait_with_output()
                })
                .unwrap();
            let rc = out.status.code().unwrap_or(-1);
            // Snapshot tree: relative paths + type.
            let mut tree = String::new();
            collect_tree(&dir, &dir, &mut tree);
            results.push((
                rc,
                String::from_utf8_lossy(&out.stdout).replace("/tmp/", "TMP/"),
                normalize_err(String::from_utf8_lossy(&out.stderr), side, &shim_g, &shim_s),
                tree,
            ));
        }
        // Normalize argv[0] paths inside stderr (prog name is the shim
        // path, which differs gn vs so).
        let g = &results[0];
        let s = &results[1];
        if g != s {
            failures.push(format!(
                "{}: gnu(rc={},out={:?},err={:?}) so(rc={},out={:?},err={:?})",
                name, g.0, g.1, g.2, s.0, s.1, s.2
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "differential failures:\n{}",
        failures.join("\n")
    );
}

fn normalize_err(err: std::borrow::Cow<str>, side: &str, g: &Path, s: &Path) -> String {
    let mut e = err.into_owned();
    e = e.replace(&g.join("rm").to_string_lossy().to_string(), "rm");
    e = e.replace(&s.join("rm").to_string_lossy().to_string(), "rm");
    e = e.replace("/tmp/", "TMP/");
    let _ = side;
    e
}

fn run_shell(dir: &Path, script: &str) {
    if script == "true" {
        return;
    }
    let st = Command::new("sh")
        .arg("-c")
        .arg(script)
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(st.success(), "setup failed: {}", script);
}

fn collect_tree(dir: &Path, root: &Path, out: &mut String) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map(|rd| rd.filter_map(|e| e.ok()).collect())
        .unwrap_or_default();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        let rel = p.strip_prefix(root).unwrap().to_string_lossy().to_string();
        let ft = fs::symlink_metadata(&p).unwrap().file_type();
        if ft.is_dir() {
            out.push_str(&format!("d {}\n", rel));
            collect_tree(&p, root, out);
        } else if ft.is_symlink() {
            out.push_str(&format!(
                "l {} -> {}\n",
                rel,
                fs::read_link(&p).unwrap().to_string_lossy()
            ));
        } else {
            out.push_str(&format!("f {}\n", rel));
        }
    }
}
