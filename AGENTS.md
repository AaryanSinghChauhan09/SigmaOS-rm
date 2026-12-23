# AGENTS.md — SigmaOS-rm

## Build & Test

```sh
cargo build
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```

## Rules

- No unsafe code (`#![forbid(unsafe_code)]`).
- No hardcoded secrets — env vars or secret manager only.
- GPL-3.0-or-later. SigmaOS identity only; no upstream project references.
- Single `main` branch; tests follow AAA pattern.
- Component manifest: `COMPONENT.toml`. Interconnect: `tools-sigmaos.sh`.
- NO DEMO & NO STUB — real working code only.
- Fidelity target: byte-identical observable behaviour vs the reference
  tool where applicable.

## Component notes

- rm(1)-compatible file remover
- Faithful port of GNU coreutils rm.c + remove.c + gnulib fts.c:
  getopt_long "dfirvIR" emulation (permute, unique-prefix, glibc
  equivalence), --interactive[=WHEN] argmatch (never/no/none, once,
  always/yes with invalid/ambiguous diagnostics + "Valid arguments"
  list), --preserve-root[=all] / --no-preserve-root (abbreviation
  rejected with "you may not abbreviate..."), hidden
  -- -presume-input-tty long option, -I prompt-once (>3 files or
  recursive), diagnose_leading_hyphen "Try 'prog ./x'" hint,
  verbatim argv[0], GNU-exact help/version + translation-note splice.
- fts-equivalent walker (FTS_CWDFD|NOSTAT|PHYSICAL|XDEV): operand
  trailing-slash normalization ("//" kept, "/"-run -> one), NAPPEND
  child-path join (parent trailing '/' supplies separator),
  readdir-order children, DT_DIR/UNKNOWN stat classification,
  FTS_DNR/ERR postorder kinds, ancestor fts_number marking on
  excise failure (parents auto-decline), FTS_DC cycle warning,
  >=10000-entry dirs sorted by dirent d_ino unless fs is
  CIFS/NFS/TMPFS (fts inode-sort optimization).
- remove.c state machine: prompt() two-phase dir handling
  (descend-into vs remove prompts), dir_status cache
  (DS_UNKNOWN/EMPTY/NONEMPTY/EACCES), write-protected detection
  (geteuid!=0 + faccessat W_OK AT_EACCESS), -d empty-dir fast
  excise at preorder, "."/".." root-level refusal, preserve-root
  dev+ino failsafe + preserve-all mount-point parent check,
  one-file-system FTS_DP dev check, EROFS->ENOENT remap,
  ignorable_missing errno set.
- unsafe confined to src/lib.rs (libc FFI: unlinkat/fstatat/
  faccessat/opendir/readdir/fstatfs/isatty/geteuid); main.rs is
  forbid(unsafe_code).
- Differential contract: stdout/stderr/exit + resulting tree
  byte-identical to GNU rm 9.4, verified across ~120 cases incl.
  interactive y/n flows, -I prompt-once, write-protected prompts,
  preserve-root, trailing-slash path forms, 10k-entry inode sort.

## Repository Skill

- Read `.agents/skills/sigmaos-rm-maintenance/SKILL.md` before changing code, tests, manifests, or documentation.
- Also load `~/.agents/skills/sigmaos-universal-component-maintenance/SKILL.md` (universal rules for all SigmaOS repos).
- Also load `~/.agents/skills/sigmaos-engineering-principles-extended/SKILL.md` (domain-specific rules).
- Also load `.agents/skills/sigmaos-debian-mint-parity/SKILL.md`, `.agents/skills/sigmaos-testing-and-verification/SKILL.md`, and `.agents/skills/sigmaos-docs-wiki-and-security/SKILL.md`.
