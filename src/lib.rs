// SPDX-License-Identifier: GPL-3.0-or-later
//! Faithful port of the GNU coreutils rm(1) support core:
//! quotearg locale/shell quoting for diagnostics, errno_str,
//! gnulib file-type strings, yesno.c prompt reader, directory_status,
//! an fts-equivalent walker (FTS_CWDFD|FTS_NOSTAT|FTS_PHYSICAL[+XDEV]
//! semantics: d_type skip-stat, fd-relative accpath ops, leaf dirs,
//! cycle detection, DNR/ERR/DP emission order, fts_number ancestor
//! marking), remove.c prompt/excise state machine, and rm.c main flow.
//! unsafe confined to this file.
#![allow(missing_docs)]

use std::sync::OnceLock;

// ------------------------------------------------------------------
// Locale detection (gnulib gettext_quote / MB_CUR_MAX)
// ------------------------------------------------------------------

/// Whether the locale codeset is UTF-8 (single-byte locales get ''
/// quotes and per-byte isprint checks, like MB_CUR_MAX == 1).
pub fn is_utf8_locale() -> bool {
    static UTF8: OnceLock<bool> = OnceLock::new();
    *UTF8.get_or_init(|| {
        // SAFETY: one-time locale probe at first use.
        unsafe {
            libc::setlocale(libc::LC_ALL, c"".as_ptr());
            let cs = libc::nl_langinfo(libc::CODESET);
            if cs.is_null() {
                return false;
            }
            let v = std::ffi::CStr::from_ptr(cs).to_string_lossy();
            let u = v.to_ascii_uppercase();
            u.contains("UTF-8") || u.contains("UTF8")
        }
    })
}

fn unibyte_locale() -> bool {
    !is_utf8_locale()
}

// ------------------------------------------------------------------
// quotearg: faithful port of quotearg_buffer_restyled for the styles
// pathchk needs (shell_escape+colon, shell_escape_always, locale).
// ------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum QStyle {
    /// Resolved shell_always_quoting_style (all shell styles resolve
    /// to this inside quotearg_buffer_restyled).
    ShellAlways,
    /// c_quoting_style (single-quote restyle).
    CQuote,
    /// locale_quoting_style.
    Locale,
}

struct QState {
    out: Vec<u8>,
    elide: bool,
    style: QStyle,
    escaping: bool,
    pending_shell_escape_end: bool,
    encountered_single_quote: bool,
    all_compat: bool,
    unibyte: bool,
    qtt_colon: bool,
}

impl QState {
    #[inline]
    fn store(&mut self, c: u8) {
        self.out.push(c);
    }

    /// START_ESC — Err means C `goto force_outer_quoting_style`.
    fn start_esc(&mut self) -> Result<(), ()> {
        if self.elide {
            return Err(());
        }
        self.escaping = true;
        if self.style == QStyle::ShellAlways && !self.pending_shell_escape_end {
            self.store(b'\'');
            self.store(b'$');
            self.store(b'\'');
            self.pending_shell_escape_end = true;
        }
        self.store(b'\\');
        Ok(())
    }

    /// END_ESC — runs before every store_c.
    fn end_esc(&mut self) {
        if self.pending_shell_escape_end && !self.escaping {
            self.store(b'\'');
            self.store(b'\'');
            self.pending_shell_escape_end = false;
        }
    }
}

/// UTF-8 quote marks for locale_quoting_style (gettext_quote fallback).
fn locale_quotes() -> (&'static [u8], &'static [u8]) {
    if is_utf8_locale() {
        ("\u{2018}".as_bytes(), "\u{2019}".as_bytes())
    } else {
        (b"'", b"'")
    }
}

/// scan one char / multibyte sequence: (length, printable)
fn scan_mb(arg: &[u8], i: usize, unibyte: bool) -> (usize, bool) {
    if unibyte {
        let c = arg[i];
        return (1, (0x20..=0x7e).contains(&c));
    }
    let rest = &arg[i..];
    match std::str::from_utf8(rest) {
        Ok(s) => {
            let ch = s.chars().next().unwrap();
            (ch.len_utf8(), is_c32print(ch))
        }
        Err(e) => {
            let v = e.valid_up_to();
            if v > 0 {
                let ch = std::str::from_utf8(&rest[..v])
                    .unwrap()
                    .chars()
                    .next()
                    .unwrap();
                (ch.len_utf8(), is_c32print(ch))
            } else {
                (1, false)
            }
        }
    }
}

extern "C" {
    /// POSIX iswprint(3); wint_t is u32 on Linux.
    fn iswprint(wc: u32) -> i32;
}

/// gnulib c32isprint on glibc/Linux resolves to the system iswprint(3)
/// under the (already set) locale.
fn is_c32print(ch: char) -> bool {
    // SAFETY: iswprint is always safe to call; the locale was set by
    // is_utf8_locale() before any multibyte scan.
    unsafe { iswprint(ch as u32) != 0 }
}

/// Result of one quotearg_buffer_restyled pass: output bytes plus the
/// state variables that persist across C's `goto process_input`
/// re-run (pending_shell_escape_end, encountered_single_quote,
/// all_c_and_shell_quote_compat are declared before the label in
/// coreutils 9.4's quotearg.c and therefore carry over).
#[derive(Default)]
pub struct QResult {
    out: Vec<u8>,
    pending_end: bool,
    all_compat: bool,
    encountered_sq: bool,
}

/// One pass of quotearg_buffer_restyled.
/// `pending0` seeds pending_shell_escape_end (nonzero only on the
/// C-faithful re-run after the single-quote scan pass).
/// Err(()) == C `goto force_outer_quoting_style`.
fn quotearg_pass(
    arg: &[u8],
    elide: bool,
    style: QStyle,
    qtt_colon: bool,
    pending0: bool,
) -> Result<QResult, ()> {
    let n = arg.len();
    let (left_quote, right_quote) = if style == QStyle::Locale {
        locale_quotes()
    } else {
        (&b"'"[..], &b"'"[..])
    };
    // quote_string: c/shell styles use "'" (shell) or "\"" (c);
    // locale uses right_quote.
    let quote_string: &[u8] = match style {
        QStyle::CQuote => b"\"",
        QStyle::Locale => right_quote,
        _ => b"'",
    };
    // is_shell: C `quoting_style == shell_always_quoting_style` after
    // style resolution — true for both ShellAlways and CQuote? No:
    // CQuote is the literal c_quoting_style, not shell_always.
    let is_shell = style == QStyle::ShellAlways;

    let mut q = QState {
        out: Vec::new(),
        elide,
        style,
        escaping: false,
        pending_shell_escape_end: pending0,
        encountered_single_quote: false,
        all_compat: true,
        unibyte: unibyte_locale(),
        qtt_colon,
    };

    // ---- style-resolution switch ----
    match style {
        QStyle::CQuote => {
            if !elide {
                q.store(b'"');
            }
        }
        QStyle::Locale => {
            if !elide {
                for &b in left_quote {
                    q.store(b);
                }
            }
        }
        QStyle::ShellAlways => {
            if !elide {
                q.store(b'\'');
            }
        }
    }

    let mut i = 0usize;
    while i < n {
        q.escaping = false;
        let mut is_right_quote = false;
        // backslash_escapes && style != shell_always && quote_string_len
        // && memeq(arg+i, quote_string)
        if style != QStyle::ShellAlways
            && !quote_string.is_empty()
            && arg[i..].starts_with(quote_string)
        {
            if elide {
                return Err(());
            }
            is_right_quote = true;
        }

        let c = arg[i];
        let mut compat = false;
        let mut esc: Option<u8> = None;
        let mut mb: Option<(usize, bool)> = None;
        let mut pre: Option<&'static [u8]> = None;

        match c {
            0 => {
                q.start_esc()?;
                if style != QStyle::ShellAlways && i + 1 < n && arg[i + 1].is_ascii_digit() {
                    q.store(b'0');
                    q.store(b'0');
                }
                // c = '0' → store_c stores '0' after the escape prefix
                q.end_esc();
                q.store(b'0');
                if !compat {
                    q.all_compat = false;
                }
                i += 1;
                continue;
            }
            b'?' => {
                // trigraph split only for c_quoting_style with
                // QA_SPLIT_TRIGRAPHS — never set for our callers.
                if is_shell && elide {
                    return Err(());
                }
            }
            0x07 => esc = Some(b'a'),
            0x08 => esc = Some(b'b'),
            0x0c => esc = Some(b'f'),
            b'\n' => {
                if is_shell && elide {
                    return Err(());
                }
                esc = Some(b'n');
            }
            b'\r' => {
                if is_shell && elide {
                    return Err(());
                }
                esc = Some(b'r');
            }
            b'\t' => {
                if is_shell && elide {
                    return Err(());
                }
                esc = Some(b't');
            }
            0x0b => esc = Some(b'v'),
            b'\\' => {
                if is_shell {
                    if elide {
                        return Err(());
                    }
                    // goto store_c: raw backslash
                } else {
                    esc = Some(b'\\');
                }
            }
            b'{' | b'}' => {
                if n == 1 {
                    // isolated → falls into #/~ group → i==0 →
                    // space/special group
                    compat = true;
                    if is_shell && elide {
                        return Err(());
                    }
                }
            }
            b'#' | b'~' => {
                if i == 0 {
                    compat = true;
                    if is_shell && elide {
                        return Err(());
                    }
                }
            }
            b' ' => {
                compat = true;
                if is_shell && elide {
                    return Err(());
                }
            }
            b'!' | b'"' | b'$' | b'&' | b'(' | b')' | b'*' | b';' | b'<' | b'=' | b'>' | b'['
            | b'^' | b'`' | b'|' => {
                if is_shell && elide {
                    return Err(());
                }
            }
            b'\'' => {
                q.encountered_single_quote = true;
                compat = true;
                if is_shell {
                    if elide {
                        return Err(());
                    }
                    pre = Some(b"'\\'");
                    q.pending_shell_escape_end = false;
                }
            }
            b'%'
            | b'+'
            | b','
            | b'-'
            | b'.'
            | b'/'
            | b'0'..=b'9'
            | b'A'..=b'Z'
            | b']'
            | b'_'
            | b'a'..=b'z'
            | b':' => {
                compat = true;
            }
            _ => {
                mb = Some(scan_mb(arg, i, q.unibyte));
            }
        }

        if let Some((m, printable)) = mb {
            compat = printable;
            if 1 < m || (!printable) {
                // multibyte sequence or unprintable unibyte char
                let ilim = i + m;
                let mut j = i;
                let mut cc = arg[j];
                loop {
                    if !printable {
                        q.start_esc()?;
                        q.store(b'0' + (cc >> 6));
                        q.store(b'0' + ((cc >> 3) & 7));
                        cc = b'0' + (cc & 7);
                    } else if is_right_quote {
                        q.store(b'\\');
                        is_right_quote = false;
                    }
                    if ilim <= j + 1 {
                        break;
                    }
                    q.end_esc();
                    q.store(cc);
                    j += 1;
                    cc = arg[j];
                }
                q.end_esc();
                q.store(cc);
                if !compat {
                    q.all_compat = false;
                }
                i = j + 1;
                continue;
            }
        }

        // quote_these_too escape: consulted when
        // ((backslash_escapes && style != shell_always) || elide)
        // && quote_these_too && bit(c).  backslash_escapes and
        // quote_string_len are always true for our styles; only ':'
        // is ever flagged.
        if !is_right_quote && (!is_shell || elide) && q.qtt_colon && c == b':' {
            q.start_esc()?;
            q.end_esc();
            q.store(b':');
            if !compat {
                q.all_compat = false;
            }
            i += 1;
            continue;
        }

        if let Some(p) = pre {
            for &b in p {
                q.store(b);
            }
        }
        if esc.is_some() {
            q.start_esc()?;
        }
        q.end_esc();
        q.store(esc.unwrap_or(c));
        if !compat {
            q.all_compat = false;
        }
        i += 1;
    }

    if q.out.is_empty() && is_shell && elide {
        return Err(());
    }

    // closing quote_string
    if !elide {
        for &b in quote_string {
            q.store(b);
        }
    }
    Ok(QResult {
        out: q.out,
        pending_end: q.pending_shell_escape_end,
        all_compat: q.all_compat,
        encountered_sq: q.encountered_single_quote,
    })
}

/// Non-elide shell_always pass with the C-faithful single-quote
/// handling: a scan pass detects whether every character is compatible
/// with both C and shell quoting; if so the result is restyled to
/// c_quoting_style, otherwise the pass re-runs with
/// pending_shell_escape_end carried over from the scan.
fn quotearg_shell_full(arg: &[u8], qtt_colon: bool) -> Vec<u8> {
    let r = quotearg_pass(arg, false, QStyle::ShellAlways, qtt_colon, false).unwrap_or_default();
    if !r.encountered_sq {
        return r.out;
    }
    if r.all_compat {
        return quotearg_pass(arg, false, QStyle::CQuote, qtt_colon, false)
            .map(|x| x.out)
            .unwrap_or_default();
    }
    quotearg_pass(arg, false, QStyle::ShellAlways, qtt_colon, r.pending_end)
        .map(|x| x.out)
        .unwrap_or_default()
}

/// quotef(): shell-escape quoting with ':' in quote_these_too.
/// Used for file-name diagnostics (coreutils quotef).
pub fn quotef(name: &[u8]) -> Vec<u8> {
    match quotearg_pass(name, true, QStyle::ShellAlways, true, false) {
        Ok(v) => v.out,
        Err(()) => quotearg_shell_full(name, false),
    }
}

/// quoteaf(): shell_escape_always_quoting_style — always '…' quoted,
/// restyled to "…" when a single quote is the only problem.
pub fn quoteaf(name: &[u8]) -> Vec<u8> {
    quotearg_shell_full(name, false)
}

/// quote(): locale_quoting_style — always quoted, C-style escapes.
pub fn quote_locale(name: &[u8]) -> Vec<u8> {
    quotearg_pass(name, false, QStyle::Locale, false, false)
        .map(|x| x.out)
        .unwrap_or_default()
}
/// Mirrors gnulib `emit_ancillary_info`: returns true when the
/// effective LC_MESSAGES locale name starts with "en_" (English
/// locales suppress the --help translation-bugs line). Applies
/// `setlocale(LC_ALL, "")` first, like `initialize_main`.
pub fn lc_messages_is_en() -> bool {
    // SAFETY: setlocale with valid category and ""/NULL pointers is
    // always safe; the returned pointer is a static C string.
    unsafe {
        libc::setlocale(libc::LC_ALL, c"".as_ptr());
        let p = libc::setlocale(libc::LC_MESSAGES, std::ptr::null());
        if p.is_null() {
            return false;
        }
        std::ffi::CStr::from_ptr(p).to_bytes().starts_with(b"en_")
    }
}

use std::ffi::CStr;
#[cfg(unix)]
#[allow(dead_code)]
fn errno() -> i32 {
    // SAFETY: __errno_location is always available on Linux/glibc.
    unsafe { *libc::__errno_location() }
}

/// strerror(3) text for `errno`, matching error(3) output.
pub fn errno_str(e: i32) -> Vec<u8> {
    // SAFETY: strerror returns a pointer to a static C string.
    unsafe {
        let p = libc::strerror(e);
        if p.is_null() {
            Vec::new()
        } else {
            CStr::from_ptr(p).to_bytes().to_vec()
        }
    }
}

#[allow(dead_code)]
fn c_str(bytes: &[u8]) -> std::ffi::CString {
    std::ffi::CString::new(bytes).expect("argv strings cannot contain NUL")
}

/// Copy a possibly-null C string into owned bytes.
#[allow(dead_code)]
unsafe fn cstr_bytes(p: *const libc::c_char) -> Option<Vec<u8>> {
    if p.is_null() {
        None
    } else {
        Some(CStr::from_ptr(p).to_bytes().to_vec())
    }
}

// ==================================================================
// shell_escape (non-always) quoting — quotearg_n_style(1,
// shell_escape_quoting_style) for diagnose_leading_hyphen.
// ==================================================================

/// shell_escape_quoting_style without colon quoting: quotes only
/// when the name contains shell-special characters.
pub fn quote_shell(name: &[u8]) -> Vec<u8> {
    match quotearg_pass(name, true, QStyle::ShellAlways, false, false) {
        Ok(v) => v.out,
        Err(()) => quotearg_shell_full(name, false),
    }
}

// ==================================================================
// gnulib c-file-type.c — file_type() for prompt diagnostics
// ==================================================================

/// c_file_type(): English type name for the "remove %s %s?" prompt.
/// Linux-reachable subset of the gnulib table (consonant-initial).
pub fn file_type(mode: u32, size: i64) -> &'static [u8] {
    if (mode & libc::S_IFMT) == libc::S_IFREG {
        return if size == 0 {
            b"regular empty file"
        } else {
            b"regular file"
        };
    }
    if (mode & libc::S_IFMT) == libc::S_IFDIR {
        return b"directory";
    }
    if (mode & libc::S_IFMT) == libc::S_IFLNK {
        return b"symbolic link";
    }
    if (mode & libc::S_IFMT) == libc::S_IFBLK {
        return b"block special file";
    }
    if (mode & libc::S_IFMT) == libc::S_IFCHR {
        return b"character special file";
    }
    if (mode & libc::S_IFMT) == libc::S_IFIFO {
        return b"fifo";
    }
    if (mode & libc::S_IFMT) == libc::S_IFSOCK {
        return b"socket";
    }
    b"weird file"
}

// ==================================================================
// yesno.c — interactive prompt reader (NLS path: getline + rpmatch)
// ==================================================================

/// yesno(): read a line from stdin; yes iff it begins with y/Y
/// (rpmatch "^[yY]"). EOF/empty → false.
pub fn yesno() -> bool {
    use std::io::Read;
    let mut buf = Vec::new();
    let mut stdin = std::io::stdin().lock();
    let mut byte = [0u8; 1];
    loop {
        match stdin.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                if byte[0] == b'\n' {
                    break;
                }
                buf.push(byte[0]);
            }
            Err(_) => break,
        }
    }
    matches!(buf.first(), Some(b'y') | Some(b'Y'))
}

// ==================================================================
// system.h helpers
// ==================================================================

/// dot_or_dotdot(): true for "." and ".." (and ".x"-style prefixes
/// that reduce to them via trailing-slash forms like "./.").
pub fn dot_or_dotdot(name: &[u8]) -> bool {
    if name.first() == Some(&b'.') {
        let sep = if name.len() > 1 && name[1] == b'.' {
            name.get(2)
        } else {
            name.get(1)
        };
        match sep {
            None => true,
            Some(&c) => c == b'/',
        }
    } else {
        false
    }
}

/// last_component(): basename after the final '/'.
pub fn last_component(path: &[u8]) -> &[u8] {
    let mut end = path.len();
    while end > 0 && path[end - 1] == b'/' {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && path[start - 1] != b'/' {
        start -= 1;
    }
    &path[start..end]
}

/// fts_alloc operand normalization (!FTS_VERBATIM): trim trailing
/// slashes keeping at most one; "//" preserved, "///" -> "/".
pub fn fts_operand_name(arg: &[u8]) -> Vec<u8> {
    let mut len = arg.len();
    if len > 2 && arg[len - 1] == b'/' {
        while len > 1 && arg[len - 2] == b'/' {
            len -= 1;
        }
    }
    arg[..len].to_vec()
}

/// directory_status(): DS_EMPTY/DS_NONEMPTY or positive errno.
/// openat(AT_FDCWD-style dirfd, name, O_RDONLY|O_DIRECTORY|O_NOCTTY|
/// O_NOFOLLOW|O_NONBLOCK) then readdir skipping "." and "..".
pub const DS_UNKNOWN: i32 = -2;
pub const DS_EMPTY: i32 = -1;
pub const DS_NONEMPTY: i32 = 0;

pub fn directory_status(dirfd: i32, name: &[u8]) -> i32 {
    let c = c_str(name);
    // SAFETY: openat on valid fd/path.
    let fd = unsafe {
        libc::openat(
            dirfd,
            c.as_ptr(),
            libc::O_RDONLY
                | libc::O_DIRECTORY
                | libc::O_NOCTTY
                | libc::O_NOFOLLOW
                | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        return errno();
    }
    // SAFETY: fdopendir on a valid fd.
    let dirp = unsafe { libc::fdopendir(fd) };
    if dirp.is_null() {
        let e = errno();
        unsafe { libc::close(fd) };
        return e;
    }
    let mut no_entries = true;
    #[allow(unused_assignments)]
    let mut saved_errno = 0i32;
    loop {
        // SAFETY: dirp valid; errno cleared before each readdir like C.
        unsafe { *libc::__errno_location() = 0 };
        let dp = unsafe { libc::readdir(dirp) };
        if dp.is_null() {
            saved_errno = errno();
            break;
        }
        let dname = unsafe { CStr::from_ptr((*dp).d_name.as_ptr()) }.to_bytes();
        // ISDOT: exactly "." or ".."
        if !(dname == b"." || dname == b"..") {
            no_entries = false;
            saved_errno = errno();
            break;
        }
    }
    unsafe { libc::closedir(dirp) };
    if no_entries && saved_errno == 0 {
        DS_EMPTY
    } else {
        saved_errno
    }
}

// ==================================================================
// fts-equivalent walker — rm uses FTS_CWDFD|FTS_NOSTAT|FTS_PHYSICAL
// (+FTS_XDEV with --one-file-system). Emits the same event sequence
// as fts_read: FTS_D preorder, children in readdir order, FTS_DP
// postorder, FTS_DNR/FTS_ERR/FTS_DC as fts.c produces them.
// ==================================================================

/// stat fields needed from lstat/fstatat.
#[derive(Clone, Copy)]
pub struct FStat {
    /// st_mode
    pub mode: u32,
    /// st_dev
    pub dev: u64,
    /// st_ino
    pub ino: u64,
    /// st_size
    pub size: i64,
}

/// lstat(path) -> (dev, ino) or errno. Used for "/" preserve-root
/// and diagnose_leading_hyphen existence checks.
pub fn lstat_pub(path: &[u8]) -> Result<(u64, u64), i32> {
    lstatat(libc::AT_FDCWD, path).map(|s| (s.dev, s.ino))
}

fn stat_buf_to_fstat(st: &libc::stat) -> FStat {
    FStat {
        mode: st.st_mode,
        dev: st.st_dev,
        ino: st.st_ino,
        size: st.st_size,
    }
}

/// fstatat(dirfd, name, AT_SYMLINK_NOFOLLOW) — fts_stat follow=false.
fn lstatat(dirfd: i32, name: &[u8]) -> Result<FStat, i32> {
    let c = c_str(name);
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: valid dirfd/path/stat buffer.
    let r = unsafe { libc::fstatat(dirfd, c.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) };
    if r < 0 {
        Err(errno())
    } else {
        Ok(stat_buf_to_fstat(&st))
    }
}

fn is_dir_mode(mode: u32) -> bool {
    (mode & libc::S_IFMT) == libc::S_IFDIR
}
fn is_lnk_mode(mode: u32) -> bool {
    (mode & libc::S_IFMT) == libc::S_IFLNK
}

/// One fts_read result, shaped for rm_fts.
#[derive(Clone, Copy, PartialEq)]
pub enum EvKind {
    /// FTS_D — preorder directory.
    D,
    /// FTS_DP — postorder directory.
    DP,
    /// FTS_DNR — directory could not be read.
    DNR,
    /// FTS_DC — ancestor cycle.
    DC,
    /// FTS_ERR — traversal I/O error.
    ERR,
    /// FTS_F/NS/SL/SLNONE/NSOK/DEFAULT — non-directory entries.
    Other,
}

/// fts-level constants.
pub const FTS_ROOTLEVEL: usize = 0;

/// Event delivered to the rm_fts state machine.
pub struct Ev {
    /// fts_info classification.
    pub kind: EvKind,
    /// fts_path — display path (operand-normalized, '/'-joined).
    pub path: Vec<u8>,
    /// fts_accpath — name relative to `dirfd`.
    pub name: Vec<u8>,
    /// fts_cwd_fd equivalent: dirfd the accpath resolves against.
    pub dirfd: i32,
    /// fts_level (0 = command-line operand).
    pub level: usize,
    /// fts_statp for directories (None for leaves/stat failures).
    pub stat: Option<FStat>,
    /// fts_errno for DNR/ERR.
    pub fts_errno: i32,
    /// fts_number — ancestor-failure mark (postorder dirs only).
    pub number: bool,
}

#[derive(Clone)]
struct ChildEnt {
    name: Vec<u8>,
    dtype: u8,
    /// dirent d_ino — stored like fts' st_ino for the inode sort.
    ino: i64,
}

/// DT_* constants (linux dirent.h values).
const DT_UNKNOWN: u8 = 0;
const DT_DIR: u8 = 4;

struct DirFrame {
    /// fts_path of this directory.
    path: Vec<u8>,
    /// fts_name/accpath basename of this directory.
    name: Vec<u8>,
    level: usize,
    stat: FStat,
    /// fd of this directory (for its children's accpath resolution).
    dirfd: i32,
    /// DIR* kept open like fts_dirp; closed on postorder.
    dirp: *mut libc::DIR,
    fts_number: bool,
    children: Vec<ChildEnt>,
    idx: usize,
    /// Postorder kind: DP or ERR(errno).
    post_dp: bool,
    post_errno: i32,
}

// DIR* is a raw pointer; the walker is !Send anyway (single-threaded).
unsafe impl Send for DirFrame {}

/// A directory emitted as FTS_D awaiting the descend decision
/// (rm may accept → descend, or fts_skip_tree → silent DP consume).
struct PendingDir {
    path: Vec<u8>,
    name: Vec<u8>,
    /// parent dirfd the name resolves against.
    dirfd: i32,
    level: usize,
    stat: FStat,
    skipped: bool,
}

/// open_and_read success payload.
type OpenRead = (*mut libc::DIR, i32, Vec<ChildEnt>, Option<i32>);

/// fts_build inode-sort: sort_by_inode triggers when the 10000th
/// dirent is read and filesystem_type isn't CIFS/NFS/TMPFS.
/// (Batches >100000 entries are merged here — a divergence only for
/// dirs beyond FTS_MAX_READDIR_ENTRIES.)
fn maybe_inode_sort(dirfd: i32, children: &mut [ChildEnt]) {
    const THRESHOLD: usize = 10_000;
    if children.len() < THRESHOLD {
        return;
    }
    // filesystem_type(): fstatfs(dir_fd)->f_type, cached per st_dev
    // in fts (single dir → single lookup).
    let mut fsb: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: valid fd/statfs buffer.
    if unsafe { libc::fstatfs(dirfd, &mut fsb) } != 0 {
        // "When in doubt, return true" → sort.
        children.sort_by_key(|c| c.ino);
        return;
    }
    const S_MAGIC_CIFS: i64 = 0xFF53_4D42;
    const S_MAGIC_NFS: i64 = 0x6969;
    const S_MAGIC_TMPFS: i64 = 0x0102_1994;
    let t = fsb.f_type as i64;
    if t == S_MAGIC_CIFS || t == S_MAGIC_NFS || t == S_MAGIC_TMPFS {
        return;
    }
    children.sort_by_key(|c| c.ino);
}

/// The fts walker. Owns operand list, dir-fd stack, pending dir.
pub struct Fts {
    operands: std::vec::IntoIter<Vec<u8>>,
    stack: Vec<DirFrame>,
    pending: Option<PendingDir>,
    /// fts_dev — dev of most recent rootlevel directory.
    fts_dev: u64,
    /// --one-file-system (FTS_XDEV).
    one_file_system: bool,
    done: bool,
}

impl Fts {
    /// fts_open equivalent.
    pub fn new(files: &[Vec<u8>], one_file_system: bool) -> Self {
        let operands: Vec<Vec<u8>> = files.iter().map(|f| fts_operand_name(f)).collect();
        Fts {
            operands: operands.into_iter(),
            stack: Vec::new(),
            pending: None,
            fts_dev: 0,
            one_file_system,
            done: false,
        }
    }

    /// opendirat(dirfd, name, O_NOFOLLOW) + fdopendir + readdir.
    /// On success returns (dirp, dirfd, children, read_err) with dirp
    /// still open (like fts_dirp). Err(errno) → FTS_DNR.
    fn open_and_read(dirfd: i32, name: &[u8]) -> Result<OpenRead, i32> {
        let c = c_str(name);
        // fts_opendir: O_NOFOLLOW for FTS_PHYSICAL without COMFOLLOW-at-root.
        // SAFETY: valid fd/path.
        let fd = unsafe {
            libc::openat(
                dirfd,
                c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOCTTY | libc::O_NOFOLLOW,
            )
        };
        if fd < 0 {
            return Err(errno());
        }
        // SAFETY: fdopendir on valid fd.
        let dirp = unsafe { libc::fdopendir(fd) };
        if dirp.is_null() {
            let e = errno();
            unsafe { libc::close(fd) };
            return Err(e);
        }
        let mut children = Vec::new();
        let mut read_err = None;
        loop {
            // SAFETY: dirp valid; clear errno like fts_build does.
            unsafe { *libc::__errno_location() = 0 };
            let dp = unsafe { libc::readdir(dirp) };
            if dp.is_null() {
                let e = errno();
                if e != 0 {
                    read_err = Some(e);
                }
                break;
            }
            let d = unsafe { &*dp };
            let dname = unsafe { CStr::from_ptr(d.d_name.as_ptr()) }.to_bytes();
            if dname == b"." || dname == b".." {
                continue;
            }
            children.push(ChildEnt {
                name: dname.to_vec(),
                dtype: d.d_type as u8,
                ino: d.d_ino as i64,
            });
        }
        // fts inode-sort optimization: with no fts_compar, a dir
        // reaching 10000 entries is sorted by d_ino unless the fs is
        // CIFS/NFS/TMPFS (dirent_inode_sort_may_be_useful).
        maybe_inode_sort(fd, &mut children);
        if children.is_empty() {
            if let Some(e) = read_err {
                // readdir failed with no entries → FTS_DNR.
                unsafe { libc::closedir(dirp) };
                return Err(e);
            }
        }
        Ok((dirp, fd, children, read_err))
    }

    /// Classify one child dirent (fts_stat for DT_DIR/DT_UNKNOWN,
    /// FTS_NSOK for other known d_types under NOSTAT+PHYSICAL).
    /// Returns (kind, stat, fts_errno); `descend` marks FTS_D.
    fn classify_child(&self, dirfd: i32, name: &[u8], dtype: u8) -> (EvKind, Option<FStat>, i32) {
        // skip_stat: NOSTAT && DT_IS_KNOWN && !DT_DIR && PHYSICAL.
        if dtype != DT_UNKNOWN && dtype != DT_DIR {
            return (EvKind::Other, None, 0); // FTS_NSOK
        }
        match lstatat(dirfd, name) {
            Err(e) => (EvKind::Other, None, e), // FTS_NS
            Ok(st) => {
                if is_dir_mode(st.mode) {
                    // enter_dir cycle check against active ancestors.
                    let cyclic = self
                        .stack
                        .iter()
                        .any(|f| f.stat.dev == st.dev && f.stat.ino == st.ino);
                    if cyclic {
                        (EvKind::DC, Some(st), 0)
                    } else {
                        (EvKind::D, Some(st), 0)
                    }
                } else {
                    // FTS_F / FTS_SL / FTS_DEFAULT — all Other to rm.
                    (EvKind::Other, Some(st), 0)
                }
            }
        }
    }

    /// Emit helper for a classified child of the top frame.
    fn child_event(&mut self) -> Option<Ev> {
        let top = self.stack.len() - 1;
        let (cname, cdtype, cpath, dirfd, level) = {
            let fr = &mut self.stack[top];
            if fr.idx >= fr.children.len() {
                return None;
            }
            let ch = fr.children[fr.idx].clone();
            fr.idx += 1;
            let cpath = join_child_path(&fr.path, &ch.name);
            (ch.name, ch.dtype, cpath, fr.dirfd, fr.level + 1)
        };
        let (kind, st, ferr) = self.classify_child(dirfd, &cname, cdtype);
        if kind == EvKind::D {
            if let Some(s) = st {
                self.pending = Some(PendingDir {
                    path: cpath.clone(),
                    name: cname.clone(),
                    dirfd,
                    level,
                    stat: s,
                    skipped: false,
                });
            }
        }
        Some(Ev {
            kind,
            path: cpath,
            name: cname,
            dirfd,
            level,
            stat: st,
            fts_errno: ferr,
            number: false,
        })
    }

    /// fts_read equivalent.
    pub fn next_event(&mut self) -> Option<Ev> {
        if self.done {
            return None;
        }
        loop {
            // Resolve a pending FTS_D node: descend or emit DP/DNR.
            if let Some(pd) = self.pending.take() {
                if pd.skipped {
                    continue;
                }
                // FTS_XDEV: dir on different device → FTS_DP immediately.
                if self.one_file_system && pd.level > FTS_ROOTLEVEL && pd.stat.dev != self.fts_dev {
                    return Some(Ev {
                        kind: EvKind::DP,
                        path: pd.path,
                        name: pd.name,
                        dirfd: pd.dirfd,
                        level: pd.level,
                        stat: Some(pd.stat),
                        fts_errno: 0,
                        number: false,
                    });
                }
                match Self::open_and_read(pd.dirfd, &pd.name) {
                    Err(e) => {
                        // fts_opendir / first-readdir failure → FTS_DNR.
                        return Some(Ev {
                            kind: EvKind::DNR,
                            path: pd.path,
                            name: pd.name,
                            dirfd: pd.dirfd,
                            level: pd.level,
                            stat: Some(pd.stat),
                            fts_errno: e,
                            number: false,
                        });
                    }
                    Ok((dirp, dirfd2, children, read_err)) => {
                        let post_dp = read_err.is_none();
                        let post_errno = read_err.unwrap_or(0);
                        self.stack.push(DirFrame {
                            path: pd.path,
                            name: pd.name,
                            level: pd.level,
                            stat: pd.stat,
                            dirfd: dirfd2,
                            dirp,
                            fts_number: false,
                            children,
                            idx: 0,
                            post_dp,
                            post_errno,
                        });
                        continue;
                    }
                }
            }

            if !self.stack.is_empty() {
                if let Some(ev) = self.child_event() {
                    return Some(ev);
                }
                // Postorder: pop frame, emit DP or ERR.
                let fr = self.stack.pop().unwrap();
                let parent_fd = self.stack.last().map(|f| f.dirfd).unwrap_or(libc::AT_FDCWD);
                let number = fr.fts_number;
                // SAFETY: closedir on valid DIR*.
                unsafe { libc::closedir(fr.dirp) };
                let kind = if fr.post_dp { EvKind::DP } else { EvKind::ERR };
                return Some(Ev {
                    kind,
                    path: fr.path,
                    name: fr.name,
                    dirfd: parent_fd,
                    level: fr.level,
                    stat: Some(fr.stat),
                    fts_errno: fr.post_errno,
                    number,
                });
            }

            // Next operand (rootlevel).
            let Some(op) = self.operands.next() else {
                self.done = true;
                return None;
            };
            match lstatat(libc::AT_FDCWD, &op) {
                Err(e) => {
                    // FTS_NS → Other-kind event.
                    return Some(Ev {
                        kind: EvKind::Other,
                        path: op.clone(),
                        name: op,
                        dirfd: libc::AT_FDCWD,
                        level: FTS_ROOTLEVEL,
                        stat: None,
                        fts_errno: e,
                        number: false,
                    });
                }
                Ok(st) => {
                    if is_dir_mode(st.mode) {
                        // fts_dev update happens when rootlevel FTS_D
                        // is returned (check_for_dir).
                        self.fts_dev = st.dev;
                        self.pending = Some(PendingDir {
                            path: op.clone(),
                            name: op.clone(),
                            dirfd: libc::AT_FDCWD,
                            level: FTS_ROOTLEVEL,
                            stat: st,
                            skipped: false,
                        });
                        return Some(Ev {
                            kind: EvKind::D,
                            path: op.clone(),
                            name: op,
                            dirfd: libc::AT_FDCWD,
                            level: FTS_ROOTLEVEL,
                            stat: Some(st),
                            fts_errno: 0,
                            number: false,
                        });
                    }
                    // FTS_F / FTS_SL / FTS_DEFAULT → Other.
                    return Some(Ev {
                        kind: EvKind::Other,
                        path: op.clone(),
                        name: op,
                        dirfd: libc::AT_FDCWD,
                        level: FTS_ROOTLEVEL,
                        stat: Some(st),
                        fts_errno: 0,
                        number: false,
                    });
                }
            }
        }
    }

    /// fts_set(FTS_SKIP) + one fts_read — fts_skip_tree.
    /// For FTS_D nodes the extra read yields the (consumed) FTS_DP;
    /// for FTS_DC/FTS_ERR it consumes and discards the next event.
    pub fn skip_tree(&mut self, kind: EvKind) {
        match kind {
            EvKind::D => {
                if let Some(pd) = self.pending.as_mut() {
                    pd.skipped = true;
                }
            }
            EvKind::DC | EvKind::ERR => {
                let _ = self.next_event();
            }
            _ => {}
        }
    }

    /// fts_dev accessor for the FTS_DP one-file-system check.
    pub fn fts_dev_pub(&self) -> u64 {
        self.fts_dev
    }

    /// mark_ancestor_dirs: set fts_number on all open dir frames,
    /// innermost-first, stopping at the first already-marked frame.
    pub fn mark_ancestor_dirs(&mut self) {
        for fr in self.stack.iter_mut().rev() {
            if fr.fts_number {
                break;
            }
            fr.fts_number = true;
        }
    }
}

/// fts_path for a child: parent_path + '/' + name (parent path may
/// itself end in '/', reproducing fts' unconditional join).
/// fts NAPPEND: a parent path already ending in '/' supplies the
/// separator ("sl/" + "x" -> "sl/x", "//" + "x" -> "//x").
fn join_child_path(parent: &[u8], name: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(parent.len() + 1 + name.len());
    v.extend_from_slice(parent);
    if !parent.ends_with(b"/") {
        v.push(b'/');
    }
    v.extend_from_slice(name);
    v
}

// ==================================================================
// remove.c — prompt/excise/rm_fts state machine + rm() entry
// ==================================================================

/// enum rm_interactive (remove.h).
#[derive(Clone, Copy, PartialEq)]
pub enum Rmi {
    /// RMI_ALWAYS
    Always,
    /// RMI_SOMETIMES
    Sometimes,
    /// RMI_NEVER
    Never,
}

/// enum RM_status (remove.h), ordered by seriousness.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
pub enum RmStatus {
    /// RM_OK
    Ok,
    /// RM_USER_ACCEPTED
    UserAccepted,
    /// RM_USER_DECLINED
    UserDeclined,
    /// RM_ERROR
    Error,
}

/// struct rm_options (remove.h), minus require_restore_cwd (rm
/// exits immediately; GNU leaves it false).
pub struct RmOpts {
    /// -f: ignore nonexistent files/args, never prompt.
    pub ignore_missing_files: bool,
    /// -i/-I/--interactive level.
    pub interactive: Rmi,
    /// --one-file-system (FTS_XDEV).
    pub one_file_system: bool,
    /// -r/-R.
    pub recursive: bool,
    /// -d.
    pub remove_empty_directories: bool,
    /// --preserve-root dev+ino of '/'; Some((dev,ino)) when active.
    pub root_dev_ino: Option<(u64, u64)>,
    /// --preserve-root=all.
    pub preserve_all_root: bool,
    /// stdin is a tty (or --presume-input-tty).
    pub stdin_tty: bool,
    /// -v.
    pub verbose: bool,
}

impl Default for RmOpts {
    fn default() -> Self {
        Self::new()
    }
}

impl RmOpts {
    /// rm_option_init().
    pub fn new() -> Self {
        RmOpts {
            ignore_missing_files: false,
            interactive: Rmi::Sometimes,
            one_file_system: false,
            recursive: false,
            remove_empty_directories: false,
            root_dev_ino: None,
            preserve_all_root: false,
            stdin_tty: isatty_stdin(),
            verbose: false,
        }
    }
}

fn isatty_stdin() -> bool {
    // SAFETY: isatty on fd 0 is always safe.
    unsafe { libc::isatty(libc::STDIN_FILENO) != 0 }
}

/// can_write_any_file(): on Linux (no PRIV_FILE_DAC_WRITE) this is
/// geteuid() == 0.
fn can_write_any_file() -> bool {
    // SAFETY: geteuid always safe.
    unsafe { libc::geteuid() == 0 }
}

fn errno_set(e: i32) {
    // SAFETY: __errno_location.
    unsafe { *libc::__errno_location() = e }
}

fn stderr_write(bytes: &[u8]) {
    // SAFETY: write to stderr.
    unsafe {
        libc::write(libc::STDERR_FILENO, bytes.as_ptr() as *const _, bytes.len());
    }
}

fn stdout_write(bytes: &[u8]) {
    // SAFETY: write to stdout.
    unsafe {
        libc::write(libc::STDOUT_FILENO, bytes.as_ptr() as *const _, bytes.len());
    }
}

/// error(0, err, "prog: msg quoted[: errstr]\n").
fn prog_err(prog: &[u8], msg: &[u8], quoted: &[u8], err: i32) {
    let mut m = prog.to_vec();
    m.extend_from_slice(b": ");
    m.extend_from_slice(msg);
    m.extend_from_slice(b" ");
    m.extend_from_slice(quoted);
    if err != 0 {
        m.extend_from_slice(b": ");
        m.extend_from_slice(&errno_str(err));
    }
    m.push(b'\n');
    stderr_write(&m);
}

fn cannot_remove(prog: &[u8], path: &[u8], err: i32) {
    prog_err(prog, b"cannot remove", &quoteaf(path), err);
}

/// write_protected_non_symlink(): 1 unwritable non-symlink, 0
/// writable/other, -1 with errno on trouble. Fills `st` (lstat).
fn write_protected_non_symlink(dirfd: i32, name: &[u8], st: &mut FStat) -> i32 {
    if can_write_any_file() {
        return 0;
    }
    match lstatat(dirfd, name) {
        Err(e) => {
            errno_set(e);
            -1
        }
        Ok(s) => {
            *st = s;
            if is_lnk_mode(s.mode) {
                return 0;
            }
            let c = c_str(name);
            // SAFETY: valid fd/path.
            let r = unsafe { libc::faccessat(dirfd, c.as_ptr(), libc::W_OK, libc::AT_EACCESS) };
            if r == 0 {
                0
            } else {
                let e = errno();
                if e == libc::EACCES {
                    1
                } else {
                    errno_set(e);
                    -1
                }
            }
        }
    }
}

/// enum Prompt_action.
#[derive(Clone, Copy, PartialEq)]
enum PromptAction {
    /// PA_DESCEND_INTO_DIR
    Descend,
    /// PA_REMOVE_DIR
    Remove,
}

/// Per-event dir_status cache (DS_UNKNOWN initially each rm_fts call).
struct DirStatus {
    v: i32,
}

impl DirStatus {
    /// get_dir_status(): cached directory_status().
    fn get(&mut self, dirfd: i32, name: &[u8]) -> i32 {
        if self.v == DS_UNKNOWN {
            self.v = directory_status(dirfd, name);
        }
        self.v
    }
}

/// prompt(): decide whether to remove `ev`, prompting if required.
/// `is_dir` is the C is_dir argument (FTS_D/DP/DNR → true).
fn prompt(
    prog: &[u8],
    ev: &Ev,
    is_dir: bool,
    x: &RmOpts,
    mode: PromptAction,
    ds: &mut DirStatus,
) -> RmStatus {
    // dirent_type: DT_DIR for dirs, DT_UNKNOWN otherwise (never LNK
    // at entry — C derives it the same way).
    let mut dirent_is_dir = is_dir;
    let dirent_is_unknown = !is_dir;
    let mut dirent_is_link = false;
    let mut write_protected = 0i32;
    let mut wp_errno = 0i32;
    let mut st = FStat {
        mode: 0,
        dev: 0,
        ino: 0,
        size: 0,
    };

    // ent->fts_number → auto-decline.
    if ev.number {
        return RmStatus::UserDeclined;
    }
    if x.interactive == Rmi::Never {
        return RmStatus::Ok;
    }

    // wp check: dirent_type != DT_LNK always holds here.
    if !x.ignore_missing_files && (x.interactive == Rmi::Always || x.stdin_tty) {
        write_protected = write_protected_non_symlink(ev.dirfd, &ev.name, &mut st);
        wp_errno = errno();
    }

    if write_protected != 0 || x.interactive == Rmi::Always {
        // Refine DT_UNKNOWN via lstat (cache_fstatat NOFOLLOW) —
        // only when 0 <= write_protected.
        if write_protected >= 0 && dirent_is_unknown {
            match lstatat(ev.dirfd, &ev.name) {
                Ok(s) => {
                    st = s;
                    if is_lnk_mode(s.mode) {
                        dirent_is_link = true;
                    } else if is_dir_mode(s.mode) {
                        dirent_is_dir = true;
                    }
                }
                Err(e) => {
                    write_protected = -1;
                    wp_errno = e;
                }
            }
        }

        if write_protected >= 0 {
            if dirent_is_link {
                // DT_LNK: permissions meaningless; prompt only under -i.
                if x.interactive != Rmi::Always {
                    return RmStatus::Ok;
                }
            } else if dirent_is_dir {
                // DT_DIR: EISDIR unless recursive or -d-removable.
                // get_dir_status called only when !recursive && -d.
                let mut cond = x.recursive;
                if !cond && x.remove_empty_directories {
                    cond = ds.get(ev.dirfd, &ev.name) != 0;
                }
                if !cond {
                    write_protected = -1;
                    wp_errno = if ds.v <= 0 { libc::EISDIR } else { ds.v };
                }
            }
        }

        let quoted_name = quoteaf(&ev.path);

        if write_protected < 0 {
            prog_err(prog, b"cannot remove", &quoted_name, wp_errno);
            return RmStatus::Error;
        }

        // Message selection — get_dir_status only at the C call sites.
        let mut msg_kind = 2; // else: "remove [write-protected] TYPE name?"
        if dirent_is_dir && mode == PromptAction::Descend {
            // get_dir_status called here (cached).
            if ds.get(ev.dirfd, &ev.name) == DS_NONEMPTY {
                msg_kind = 0; // descend into [write-protected] directory
            }
        }
        if msg_kind == 2 && ds.v > 0 {
            // 0 < *dir_status — cache only, no new call.
            if !(x.remove_empty_directories && ds.v == libc::EACCES) {
                prog_err(prog, b"cannot remove", &quoted_name, ds.v);
                return RmStatus::Error;
            }
            if mode == PromptAction::Descend {
                return RmStatus::Ok;
            }
            msg_kind = 1; // attempt removal of inaccessible directory
        }

        let mut m = prog.to_vec();
        m.extend_from_slice(b": ");
        match msg_kind {
            0 => {
                if write_protected != 0 {
                    m.extend_from_slice(b"descend into write-protected directory ");
                } else {
                    m.extend_from_slice(b"descend into directory ");
                }
                m.extend_from_slice(&quoted_name);
                m.extend_from_slice(b"? ");
            }
            1 => {
                m.extend_from_slice(b"attempt removal of inaccessible directory ");
                m.extend_from_slice(&quoted_name);
                m.extend_from_slice(b"? ");
            }
            _ => {
                // Fresh-ish lstat for file_type (cache_fstatat).
                if let Ok(s) = lstatat(ev.dirfd, &ev.name) {
                    st = s;
                }
                if write_protected != 0 {
                    m.extend_from_slice(b"remove write-protected ");
                } else {
                    m.extend_from_slice(b"remove ");
                }
                m.extend_from_slice(file_type(st.mode, st.size));
                m.extend_from_slice(b" ");
                m.extend_from_slice(&quoted_name);
                m.extend_from_slice(b"? ");
            }
        }
        stderr_write(&m);

        return if yesno() {
            RmStatus::UserAccepted
        } else {
            RmStatus::UserDeclined
        };
    }
    RmStatus::Ok
}

/// nonexistent_file_errno(): errnos guaranteeing the object is absent.
fn nonexistent_file_errno(errnum: i32) -> bool {
    matches!(
        errnum,
        libc::EILSEQ | libc::EINVAL | libc::ENOENT | libc::ENOTDIR
    )
}

/// excise(): unlinkat the fts object; verbose on success.
fn excise(prog: &[u8], fts: &mut Fts, ev: &Ev, x: &RmOpts, is_dir: bool) -> RmStatus {
    let flag = if is_dir { libc::AT_REMOVEDIR } else { 0 };
    let c = c_str(&ev.name);
    // SAFETY: valid dirfd/name.
    let r = unsafe { libc::unlinkat(ev.dirfd, c.as_ptr(), flag) };
    if r == 0 {
        if x.verbose {
            let mut m = Vec::new();
            if is_dir {
                m.extend_from_slice(b"removed directory ");
            } else {
                m.extend_from_slice(b"removed ");
            }
            m.extend_from_slice(&quoteaf(&ev.path));
            m.push(b'\n');
            stdout_write(&m);
        }
        return RmStatus::Ok;
    }
    let mut err = errno();

    // EROFS remap: kernels report EROFS even for missing files.
    if err == libc::EROFS {
        match lstatat(ev.dirfd, &ev.name) {
            Err(e) if e == libc::ENOENT => err = libc::ENOENT,
            _ => err = libc::EROFS,
        }
    }

    if x.ignore_missing_files && nonexistent_file_errno(err) {
        return RmStatus::Ok;
    }

    // FTS_DNR: prefer the earlier, more descriptive fts_errno.
    if ev.kind == EvKind::DNR
        && (err == libc::ENOTEMPTY
            || err == libc::EISDIR
            || err == libc::ENOTDIR
            || err == libc::EEXIST)
        && ev.fts_errno != 0
    {
        err = ev.fts_errno;
    }
    cannot_remove(prog, &ev.path, err);
    fts.mark_ancestor_dirs();
    RmStatus::Error
}

/// UPDATE_STATUS: Error wins; UserDeclined downgrades only Ok.
fn update_status(status: &mut RmStatus, new: RmStatus) {
    if new == RmStatus::Error || (new == RmStatus::UserDeclined && *status == RmStatus::Ok) {
        *status = new;
    }
}

/// file_name_concat(dir, "..") for preserve_all_root.
fn file_name_concat(dir: &[u8], suffix: &[u8]) -> Option<Vec<u8>> {
    if dir.is_empty() {
        return None;
    }
    let mut v = Vec::with_capacity(dir.len() + 1 + suffix.len());
    v.extend_from_slice(dir);
    if !dir.ends_with(b"/") {
        v.push(b'/');
    }
    v.extend_from_slice(suffix);
    Some(v)
}

/// ROOT_DEV_INO_WARN.
fn root_dev_ino_warn(prog: &[u8], path: &[u8]) {
    let mut m = prog.to_vec();
    m.extend_from_slice(b": ");
    if path == b"/" {
        m.extend_from_slice(b"it is dangerous to operate recursively on ");
        m.extend_from_slice(&quoteaf(path));
    } else {
        m.extend_from_slice(b"it is dangerous to operate recursively on ");
        m.extend_from_slice(&quoteaf(path));
        m.extend_from_slice(b" (same as ");
        m.extend_from_slice(&quoteaf(b"/"));
        m.push(b')');
    }
    m.push(b'\n');
    m.extend_from_slice(prog);
    m.extend_from_slice(b": use --no-preserve-root to override this failsafe\n");
    stderr_write(&m);
}

/// rm_fts(): process one fts event.
fn rm_fts(prog: &[u8], fts: &mut Fts, ev: &Ev, x: &RmOpts, status: &mut RmStatus) {
    let mut ds = DirStatus { v: DS_UNKNOWN };
    match ev.kind {
        EvKind::D => {
            // Preorder directory.
            if !x.recursive
                && !(x.remove_empty_directories && {
                    // get_dir_status — only evaluated under -d.
                    ds.get(ev.dirfd, &ev.name) != 0
                })
            {
                let err = if x.remove_empty_directories {
                    libc::ENOTEMPTY
                } else {
                    libc::EISDIR
                };
                cannot_remove(prog, &ev.path, err);
                fts.mark_ancestor_dirs();
                fts.skip_tree(EvKind::D);
                *status = RmStatus::Error;
                return;
            }

            if ev.level == FTS_ROOTLEVEL {
                // "." / ".." operand refusal.
                if dot_or_dotdot(last_component(&ev.name)) {
                    let mut m = prog.to_vec();
                    m.extend_from_slice(b": refusing to remove ");
                    m.extend_from_slice(&quoteaf(b"."));
                    m.extend_from_slice(b" or ");
                    m.extend_from_slice(&quoteaf(b".."));
                    m.extend_from_slice(b" directory: skipping ");
                    m.extend_from_slice(&quoteaf(&ev.path));
                    m.push(b'\n');
                    stderr_write(&m);
                    fts.skip_tree(EvKind::D);
                    *status = RmStatus::Error;
                    return;
                }

                // preserve-root failsafe.
                if let (Some((rd, ri)), Some(s)) = (x.root_dev_ino, ev.stat) {
                    if s.dev == rd && s.ino == ri {
                        root_dev_ino_warn(prog, &ev.path);
                        fts.skip_tree(EvKind::D);
                        *status = RmStatus::Error;
                        return;
                    }
                }

                // --preserve-root=all.
                if x.preserve_all_root {
                    let mut failed = false;
                    let mut pdev = 0u64;
                    match file_name_concat(&ev.name, b"..") {
                        None => failed = true,
                        Some(p) => match lstatat(libc::AT_FDCWD, &p) {
                            Err(_) => {
                                let mut m = prog.to_vec();
                                m.extend_from_slice(b": failed to stat ");
                                m.extend_from_slice(&quoteaf(&p));
                                m.extend_from_slice(b": skipping ");
                                m.extend_from_slice(&quoteaf(&ev.name));
                                m.push(b'\n');
                                stderr_write(&m);
                                failed = true;
                            }
                            Ok(s) => pdev = s.dev,
                        },
                    }
                    let arg_dev = ev.stat.map(|s| s.dev).unwrap_or(0);
                    if failed || pdev != arg_dev {
                        if !failed {
                            let mut m = prog.to_vec();
                            m.extend_from_slice(b": skipping ");
                            m.extend_from_slice(&quoteaf(&ev.path));
                            m.extend_from_slice(b", since it's on a different device\n");
                            m.extend_from_slice(prog);
                            m.extend_from_slice(b": and --preserve-root=all is in effect\n");
                            stderr_write(&m);
                        }
                        fts.skip_tree(EvKind::D);
                        *status = RmStatus::Error;
                        return;
                    }
                }
            }

            let s = prompt(prog, ev, true, x, PromptAction::Descend, &mut ds);
            if s == RmStatus::UserAccepted && ds.v == DS_EMPTY {
                // Empty dir accepted at preorder: excise immediately.
                let s2 = excise(prog, fts, ev, x, true);
                if s2 == RmStatus::Ok {
                    fts.skip_tree(EvKind::D);
                }
                update_status(status, s2);
                return;
            }
            if !(s == RmStatus::Ok || s == RmStatus::UserAccepted) {
                fts.mark_ancestor_dirs();
                fts.skip_tree(EvKind::D);
            }
            update_status(status, s);
        }

        _ => {
            // FTS_F/NS/SL/SLNONE/NSOK/DEFAULT + FTS_DP/DNR/DC/ERR.
            if ev.kind == EvKind::DP
                && x.one_file_system
                && ev.level > FTS_ROOTLEVEL
                && ev.stat.map(|s| s.dev) != Some(fts.fts_dev_pub())
            {
                fts.mark_ancestor_dirs();
                let mut m = prog.to_vec();
                m.extend_from_slice(b": skipping ");
                m.extend_from_slice(&quoteaf(&ev.path));
                m.extend_from_slice(b", since it's on a different device\n");
                stderr_write(&m);
                *status = RmStatus::Error;
                return;
            }

            match ev.kind {
                EvKind::DC => {
                    // emit_cycle_warning
                    let mut m = prog.to_vec();
                    m.extend_from_slice(b": WARNING: Circular directory structure.\n");
                    m.extend_from_slice(
                        b"This almost certainly means that you have a corrupted file system.\n",
                    );
                    m.extend_from_slice(b"NOTIFY YOUR SYSTEM MANAGER.\n");
                    m.extend_from_slice(b"The following directory is part of the cycle:\n  ");
                    m.extend_from_slice(&quotef(&ev.path));
                    m.push(b'\n');
                    stderr_write(&m);
                    fts.skip_tree(EvKind::DC);
                    *status = RmStatus::Error;
                    return;
                }
                EvKind::ERR => {
                    prog_err(prog, b"traversal failed:", &quotef(&ev.path), ev.fts_errno);
                    // error() puts ": errstr" after the quoted arg —
                    // prog_err already emits "msg quoted: errstr".
                    fts.skip_tree(EvKind::ERR);
                    *status = RmStatus::Error;
                    return;
                }
                _ => {}
            }

            let is_dir = ev.kind == EvKind::DP || ev.kind == EvKind::DNR;
            let s = prompt(prog, ev, is_dir, x, PromptAction::Remove, &mut ds);
            if !(s == RmStatus::Ok || s == RmStatus::UserAccepted) {
                update_status(status, s);
                return;
            }
            let s2 = excise(prog, fts, ev, x, is_dir);
            update_status(status, s2);
        }
    }
}

/// rm(): the remove.c entry — walk operands, fold statuses.
pub fn rm_run(prog: &[u8], files: &[Vec<u8>], x: &RmOpts) -> i32 {
    let mut status = RmStatus::Ok;
    if !files.is_empty() {
        let mut fts = Fts::new(files, x.one_file_system);
        while let Some(ev) = fts.next_event() {
            rm_fts(prog, &mut fts, &ev, x, &mut status);
        }
    }
    if status == RmStatus::Error {
        1
    } else {
        0
    }
}
