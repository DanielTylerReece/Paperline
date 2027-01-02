// SPDX-License-Identifier: AGPL-3.0-or-later
//! Device rules of `cargo xtask readonly-gate`: in M1 nothing can write to the tablet.
//!
//! **Threat model.** These rules catch *accidental* write paths added by future contributors:
//! an ordinary-looking call, refactor or command line that would let Paperline change the
//! tablet. Deliberate obfuscation (macros, trait indirection, generics, calls built from
//! strings, and the like) is out of scope and left to code review; the residuals known when
//! this gate was written are listed in Task D2's report.
//!
//! - R1 reads tokens, so comments and string literals never trip it (the bridge's log filter
//!   names the SSH crates' targets as strings, CA12). It keeps the SSH crates' names out of every
//!   product file other than `ssh/wire.rs`.
//! - R2 is an allow-list: outside its tests, `ssh/wire.rs` may call only the functions and
//!   methods named in `WIRE_CALLS` (read by tokens), plus a textual deny list kept as a second
//!   net, a rule that `OpenFlags` only ever appears as `OpenFlags::READ`, and a rule that only
//!   the SFTP channel becomes a byte stream. So that the allow-list sees every call, call forms
//!   it cannot attribute are refused (`)(`, `](`, and a function of the SSH crates named without
//!   being called), and nothing of the SSH crates leaves the file: every type a `pub` signature
//!   names must be on `TYPE_ALLOW` (Paperline's and std's, so neither an SSH type nor an alias
//!   of one nor any other foreign type passes), as must the types of every trait impl other than
//!   the SSH client handler's; no conversion, borrow, deref, iteration or index trait
//!   (`FORBIDDEN_IMPLS`) is implemented; an alias of an SSH type counts as one; there is no
//!   `pub use`; and `ssh/wire.rs` declares no module.
//! - R5 reads every command line as the shell would: a forbidden program is found as the first
//!   word of a command, at the start and after every separator (newline, `;`, `&`, `&&`, `|`,
//!   `||`, `(`, `$(`, backtick, `{`) and after `-exec`; redirections, a lone `|`, `-delete`,
//!   device paths and the boot environment are found anywhere. A template file or build script
//!   that exists must have its region. The build script composes the backup command lines from
//!   two sources only: its region, scanned like the template file, and the data file's roots,
//!   which it checks against its own character rules. Outside the region every string literal
//!   may hold only format placeholders, spaces and colons, and the script may not declare a
//!   module (inline, from a file or with `#[path]`), use a macro that makes text (`stringify!`,
//!   `concat!`, `include!`, `include_str!`, `include_bytes!`, `env!`, `option_env!`), hold a
//!   byte or C string, hold a char literal other than `/ . _ -`, or read any input but the data
//!   file (`read_to_string(DATA)`) and `var(OUT_DIR)`. The gate also reads that data file,
//!   `tablet-backup-set.toml`, and checks every root itself (the build script's rules: the
//!   character set, the components, the never-read roots, no overlap; plus R5's fragments), so
//!   text read from the data file reaches a command line as roots the gate has checked. The
//!   gate does not read the build script's code: any other use of the data file's text, and
//!   characters computed at run time (a `char` made from a number), are left to review and to
//!   the template tests.
//! - The rest is textual on purpose: obvious, and a false positive is fixed by rewording a
//!   comment.

use proc_macro2::{Delimiter, Spacing, TokenStream, TokenTree};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const WIRE: &str = "crates/pl-device/src/ssh/wire.rs";
const TEMPLATES: &str = "crates/pl-device/src/ssh/templates.rs";
const BUILD: &str = "crates/pl-device/build.rs";
/// The backup set the build script turns into the backup command lines; the gate checks its roots.
const BACKUP_SET: &str = "crates/pl-device/tablet-backup-set.toml";
const DEVICE_CRATE: &str = "crates/pl-device";
const DEVICE_SRC: &str = "crates/pl-device/src";
/// Test-only crates: they hold the fixture server, which needs the SSH crates.
const TEST_CRATES: [&str; 2] = ["pl-testkit", "pl-bench"];

/// R2 (allow-list): every function, method, constructor and tuple pattern `ssh/wire.rs` may name
/// before a `(` outside its `#[cfg(test)]` items. Each is a read, a connection step or plain
/// Rust. Anything else (every write-capable method of russh and russh-sftp included) is a
/// finding; adding a name here is a reviewed change to the gate.
const WIRE_CALLS: [&str; 44] = [
    // Rust and std: constructors, patterns, Option/Result/Mutex/str helpers.
    "Some",
    "Ok",
    "Err",
    "new",
    "default",
    "from_secs",
    "map",
    "map_err",
    "ok",
    "ok_or",
    "and_then",
    "unwrap_or",
    "is_some",
    "clone",
    "lock",
    "to_vec",
    "to_string",
    "to_owned",
    "into_owned",
    "from_utf8_lossy",
    // tokio: one deadline for the sign-in
    "now",
    "timeout_at",
    // pl-device's own items
    "invalid",
    "dial",
    "absent",
    "presented",
    "Expect",
    // Patterns over the SSH crates' enums.
    "Status",
    "Certificate",
    // russh: connect, check the key, authenticate, run one command, read its output, close.
    "connect",
    "fingerprint",
    "authenticate_password",
    "success",
    "channel_open_session",
    "exec",
    "request_subsystem",
    "wait",
    "close",
    "disconnect",
    // russh-sftp: the SFTP channel's stream, the session, and reads.
    "into_stream",
    "symlink_metadata",
    "open_with_flags",
    "read_link",
    "read",
];

/// R2 (allow-list): the only macro `ssh/wire.rs` may invoke outside its tests.
const WIRE_MACROS: [&str; 1] = ["matches"];

/// R2 (type allow-list): every type a `pub`, `pub(crate)` or `pub(super)` signature of
/// `ssh/wire.rs` may name (parameters, returns, fields, constants, aliases), and every type in
/// the associated types and method signatures of its trait impls. Paperline's own wire types
/// and the std types wire.rs uses today; anything else, an SSH type, an alias of one or any
/// other foreign type, is a finding.
const TYPE_ALLOW: [&str; 18] = [
    // Paperline
    "Conn",
    "Exec",
    "SftpRead",
    "Stat",
    "RemoteFile",
    "DeviceError",
    // std
    "str",
    "String",
    "u8",
    "u16",
    "u32",
    "u64",
    "usize",
    "bool",
    "Option",
    "Result",
    "Vec",
    "Duration",
];

/// R2: traits whose impl would hand an inner value out (conversion, borrowing, deref,
/// iteration, indexing). None may be implemented in `ssh/wire.rs`.
const FORBIDDEN_IMPLS: [&str; 13] = [
    "Deref",
    "DerefMut",
    "AsRef",
    "AsMut",
    "Borrow",
    "BorrowMut",
    "From",
    "Into",
    "TryFrom",
    "TryInto",
    "IntoIterator",
    "Index",
    "IndexMut",
];

/// Keywords and other words that are never type names in a signature.
const NOT_TYPES: [&str; 24] = [
    "self", "Self", "mut", "dyn", "impl", "where", "for", "crate", "super", "as", "fn", "unsafe",
    "extern", "ref", "const", "async", "move", "static", "struct", "enum", "type", "trait",
    "union", "pub",
];

/// Words that introduce an item and are followed by its name.
const ITEM_KEYWORDS: [&str; 8] = [
    "fn", "struct", "enum", "type", "const", "static", "trait", "union",
];

/// R2 (second net): write-capable names of the pinned russh 0.65.4 and russh-sftp 4.0.0, found
/// as text anywhere in `ssh/wire.rs` (tests and comments included).
const WIRE_FORBIDDEN: [&str; 53] = [
    "OpenFlags::WRITE",
    "OpenFlags::CREATE",
    "OpenFlags::APPEND",
    "OpenFlags::TRUNCATE",
    "OpenFlags::EXCLUDE",
    "OpenFlags::all",
    "from_bits",
    ".create(",
    ".create_dir(",
    ".remove_file(",
    ".remove_dir(",
    ".remove(",
    ".rename(",
    "posix_rename(",
    "hardlink(",
    ".symlink(",
    ".set_metadata(",
    "setstat(",
    "mkdir(",
    "rmdir(",
    "fsync(",
    ".extended(",
    ".set_len(",
    ".sync_all(",
    ".flush(",
    ".shutdown(",
    ".write(",
    ".write_all(",
    "write_all_buf(",
    "write_buf(",
    "write_vectored(",
    "write_nowait",
    "RawSftpSession",
    "AsyncWrite",
    "io::copy",
    "copy_bidirectional",
    ".data(",
    "data_bytes(",
    "extended_data(",
    "extended_data_bytes(",
    ".exit_status(",
    ".request_shell(",
    ".request_pty(",
    ".set_env(",
    ".signal(",
    ".window_change(",
    ".split(",
    "tcpip",
    "streamlocal",
    "x11",
    "agent",
    "make_writer",
    "send_global_request",
];

/// R2 (second net): never in `ssh/wire.rs`.
const WIRE_UNSAFE: [&str; 2] = ["unsafe", "transmute"];

/// R5: programs and shell builtins a tablet command line may never run as a command (first word
/// of a command, path stripped). They write, delete, move, change permissions or system state,
/// fetch or send, touch disks, flash or the boot environment, install packages, or run another
/// program (shells, wrappers, `eval`, `exec`, `xargs`).
const SHELL_COMMANDS: &[&str] = &[
    // files
    "rm",
    "rmdir",
    "unlink",
    "mv",
    "cp",
    "dd",
    "ln",
    "link",
    "install",
    "tee",
    "truncate",
    "shred",
    "touch",
    "mkdir",
    "mknod",
    "mkfifo",
    "mktemp",
    "split",
    "csplit",
    "sed",
    "awk",
    "gawk",
    "patch",
    "tar",
    "cpio",
    "gzip",
    "gunzip",
    "bzip2",
    "bunzip2",
    "xz",
    "unxz",
    "zip",
    "unzip",
    "rsync",
    // network
    "scp",
    "sftp",
    "ssh",
    "wget",
    "curl",
    "nc",
    "netcat",
    "socat",
    "ftpget",
    "ftpput",
    "tftp",
    // permissions
    "chmod",
    "chown",
    "chgrp",
    "chattr",
    "setfacl",
    "setfattr",
    "chcon",
    "restorecon",
    // system state
    "systemctl",
    "service",
    "mount",
    "umount",
    "swapon",
    "swapoff",
    "reboot",
    "poweroff",
    "halt",
    "shutdown",
    "init",
    "telinit",
    "kill",
    "killall",
    "pkill",
    "renice",
    "sysctl",
    "modprobe",
    "insmod",
    "rmmod",
    "hwclock",
    "date",
    "timedatectl",
    "hostname",
    "hostnamectl",
    "ip",
    "ifconfig",
    "route",
    "iptables",
    "ip6tables",
    "nft",
    "udhcpc",
    "wpa_cli",
    "rfkill",
    "crontab",
    "at",
    "journalctl",
    "loginctl",
    "passwd",
    "chpasswd",
    "useradd",
    "usermod",
    "userdel",
    "adduser",
    "deluser",
    "groupadd",
    "groupdel",
    "xochitl",
    // disks, flash, boot environment
    "fdisk",
    "sfdisk",
    "parted",
    "losetup",
    "blkdiscard",
    "wipefs",
    "flash_erase",
    "flash_eraseall",
    "flash_lock",
    "flash_unlock",
    "flashcp",
    "nandwrite",
    "nanddump",
    "nandtest",
    "mtd_debug",
    "ubiformat",
    "ubimkvol",
    "ubirmvol",
    "ubiattach",
    "ubidetach",
    "ubiupdatevol",
    "fw_setenv",
    "fw_printenv",
    "mkswap",
    "tune2fs",
    "resize2fs",
    "e2label",
    // packages and updates
    "opkg",
    "toltecctl",
    "update_engine_client",
    "swupdate",
    "rauc",
    // other programs: shells, wrappers, interpreters
    "sh",
    "bash",
    "ash",
    "dash",
    "zsh",
    "busybox",
    "env",
    "exec",
    "eval",
    "source",
    ".",
    "command",
    "builtin",
    "nohup",
    "nice",
    "ionice",
    "timeout",
    "xargs",
    "sudo",
    "su",
    "doas",
    "chroot",
    "setsid",
    "stdbuf",
    "watch",
    "flock",
    "start-stop-daemon",
    "perl",
    "python",
    "python3",
    "lua",
    // hardware writers without a /dev/ path, in-place editors and converters, decoders that
    // write a file, device managers (re-review minor 11)
    "devmem",
    "i2cset",
    "vi",
    "ed",
    "ex",
    "dos2unix",
    "unix2dos",
    "unlzma",
    "lzop",
    "uudecode",
    "openssl",
    "udevadm",
];

/// R5: program-name prefixes that are never allowed (filesystem makers and checkers).
const SHELL_COMMAND_PREFIXES: [&str; 5] = ["mkfs", "mke2fs", "mkdosfs", "fsck", "e2fsck"];

/// R5: fragments never allowed anywhere in a command line: redirections (`>` also covers `>>`
/// and `2>`), command substitution, find's deleting and file-writing actions, device paths, and
/// the boot environment (no command touches the boot partitions).
const SHELL_FRAGMENTS: [&str; 9] = [
    ">", "<", "`", "$(", "-delete", "-fprint", "-fls", "/dev/", "uboot",
];

/// R5: shell words after which the next word is a command again.
const SHELL_KEYWORDS: [&str; 11] = [
    "if", "then", "else", "elif", "fi", "do", "done", "while", "until", "!", "time",
];

/// R5: find actions whose next word is a program find runs.
const FIND_EXEC: [&str; 4] = ["-exec", "-execdir", "-ok", "-okdir"];

/// Rust keywords that can stand before a `(` without being a call.
const RUST_KEYWORDS: [&str; 16] = [
    "as", "async", "await", "break", "else", "fn", "for", "if", "in", "let", "match", "move",
    "mut", "pub", "return", "while",
];

const BEGIN: &str = "// BEGIN COMMAND LINES";
const END: &str = "// END COMMAND LINES";
/// Rule name under which A1's `readonly-gate` prints these findings.
const RULE: &str = "tablet-readonly";

/// The hook in `readonly::EXTRA_CHECKS`: every device-rule line as a `Finding`.
pub fn check(repo_root: &Path) -> Vec<super::Finding> {
    findings(repo_root)
        .into_iter()
        .map(|line| {
            let (file, detail) = line.split_once(": ").unwrap_or((DEVICE_SRC, line.as_str()));
            super::Finding {
                file: file.to_owned(),
                rule: RULE,
                detail: detail.to_owned(),
            }
        })
        .collect()
}

/// Runs every device rule on the repository at `repo_root`, one `<file>: <what> (Rn)` line per
/// finding. Empty = pass.
fn findings(repo_root: &Path) -> Vec<String> {
    let mut findings = Vec::new();
    let mut device_exec_lines: Vec<(String, String)> = Vec::new();

    for (rel, text) in product_sources(repo_root) {
        let in_device = rel.starts_with(DEVICE_SRC);
        // R1
        if rel != WIRE && names_ssh_crate(&text) {
            findings.push(format!("{rel}: only {WIRE} may name the SSH crates (R1)"));
        }
        // R7
        if text.contains("TabletWrite") {
            findings.push(format!("{rel}: TabletWrite does not exist in M1 (R7)"));
        }
        if !in_device {
            continue;
        }
        // R4
        if text.contains("leak(") {
            findings.push(format!(
                "{rel}: leak( could turn a built string into a static one (R4)"
            ));
        }
        // R6
        let file = rel.rsplit('/').next().unwrap_or_default();
        if file != "discover.rs" && file != "lib.rs" && text.contains("discover::") {
            findings.push(format!(
                "{rel}: nothing inside pl-device may start a scan (R6)"
            ));
        }
        if rel == WIRE {
            findings.extend(wire_findings(&rel, &text));
        } else {
            for line in text.lines().filter(|line| line.contains(".exec(")) {
                device_exec_lines.push((rel.clone(), line.trim().to_owned()));
            }
        }
    }

    let device_crate = repo_root.join(DEVICE_CRATE).is_dir();

    // R3, caller half. Skipped when the crate does not exist yet.
    if repo_root.join(WIRE).exists() {
        match device_exec_lines.as_slice() {
            [(rel, line)] => {
                if !line.contains(".command_line()") {
                    findings.push(format!(
                        "{rel}: the one exec call must pass Template::command_line() (R3)"
                    ));
                }
            }
            lines => findings.push(format!(
                "{DEVICE_SRC}: expected exactly one caller of exec, found {} (R3)",
                lines.len()
            )),
        }
    }

    // R5
    for (rel, required) in [(TEMPLATES, true), (BUILD, false)] {
        let text = match std::fs::read_to_string(repo_root.join(rel)) {
            Ok(text) => text,
            // A missing template file must fail, never pass unscanned.
            Err(_) if required && device_crate => {
                findings.push(format!(
                    "{rel}: the template file is missing or unreadable (R5)"
                ));
                continue;
            }
            Err(_) => continue,
        };
        let regions = command_regions(&text);
        // A file that exists must have its region: without one it would pass unscanned. Only a
        // missing build script is optional (the crate may have none).
        if regions.is_empty() {
            findings.push(format!("{rel}: no `{BEGIN}` … `{END}` region (R5)"));
        }
        let region = regions.join("\n");
        for problem in shell_problems(&region) {
            findings.push(format!("{rel}: command line {problem} (R5)"));
        }
        if rel == BUILD {
            for problem in build_script_problems(&text) {
                findings.push(format!("{rel}: {problem} (R5)"));
            }
            // The roots the build script splices into the lines: checked here, not by trusting
            // the build script's own checks.
            match std::fs::read_to_string(repo_root.join(BACKUP_SET)) {
                Ok(set) => {
                    for problem in backup_set_problems(&set) {
                        findings.push(format!("{BACKUP_SET}: {problem} (R5)"));
                    }
                }
                Err(_) => findings.push(format!(
                    "{BACKUP_SET}: the backup set is missing or unreadable (R5)"
                )),
            }
        }
    }
    findings
}

/// R2 and the wire half of R3, for the text of `ssh/wire.rs`.
fn wire_findings(rel: &str, text: &str) -> Vec<String> {
    let mut findings = Vec::new();
    // R2, allow-list
    match text.parse::<TokenStream>() {
        Ok(tokens) => {
            let mut russh = russh_imports(tokens.clone());
            resolve_ssh_aliases(&tokens, &mut russh);
            let mut used = WireUse {
                russh,
                ..WireUse::default()
            };
            wire_use(tokens, false, false, &mut used);
            // R2, type allow-list, conversion impls and impl headers.
            for named in &used.foreign_types {
                findings.push(format!(
                    "{rel}: {named}, which is not on the type allow-list (R2)"
                ));
            }
            for implemented in &used.forbidden_impls {
                findings.push(format!(
                    "{rel}: implements {implemented}; conversion, borrow, deref, iteration and index impls are not allowed in wire.rs (R2)"
                ));
            }
            for header in &used.ssh_impl_headers {
                findings.push(format!(
                    "{rel}: an impl names the SSH crates' {header} in its header (R2)"
                ));
            }
            // R2, surface: no russh value or type leaves wire.rs, and wire.rs stays one file.
            for exposed in &used.exposed {
                findings.push(format!(
                    "{rel}: {exposed} to other files; no pub item may name the SSH crates (R2)"
                ));
            }
            if used.reexports > 0 {
                findings.push(format!("{rel}: re-exports with `pub use` (R2)"));
            }
            for module in &used.modules {
                findings.push(format!(
                    "{rel}: declares module {module}; wire.rs must stay one file (R2)"
                ));
            }
            // R2, call forms the allow-list cannot attribute.
            if used.value_calls > 0 {
                findings.push(format!(
                    "{rel}: calls the value of a parenthesis or bracket (`)(` or `](`), which the allow-list cannot check (R2)"
                ));
            }
            for path in &used.fn_pointers {
                findings.push(format!(
                    "{rel}: names {path} without calling it, a function value the allow-list cannot check (R2)"
                ));
            }
            for name in &used.calls {
                if !WIRE_CALLS.contains(&name.as_str()) {
                    findings.push(format!(
                        "{rel}: calls {name}, which is not on the allow-list (R2)"
                    ));
                }
            }
            for name in &used.macros {
                if !WIRE_MACROS.contains(&name.as_str()) {
                    findings.push(format!(
                        "{rel}: invokes {name}!, which is not on the allow-list (R2)"
                    ));
                }
            }
            if used.open_flags_other_than_read {
                findings.push(format!(
                    "{rel}: OpenFlags may only appear as a lone OpenFlags::READ argument (R2)"
                ));
            }
            // R3, wire half: the command parameter is a compile-time string, and nothing else
            // in the file is called `command` with another type.
            if used.static_commands == 0 {
                findings.push(format!(
                    "{rel}: exec must take `command: &'static str` (R3)"
                ));
            }
            if used.other_commands > 0 {
                findings.push(format!(
                    "{rel}: every `command:` must be a `&'static str` (R3)"
                ));
            }
        }
        Err(_) => findings.push(format!("{rel}: does not tokenise (R2, R3)")),
    }
    // R2, second net
    for token in WIRE_FORBIDDEN {
        if text.contains(token) {
            findings.push(format!("{rel}: contains {token} (R2)"));
        }
    }
    for word in WIRE_UNSAFE {
        if contains_word(text, word) {
            findings.push(format!("{rel}: contains {word} (R2)"));
        }
    }
    // R2: only the SFTP channel becomes a byte stream, straight into the SFTP session.
    let streams: Vec<&str> = text
        .lines()
        .filter(|line| line.contains("into_stream("))
        .collect();
    if streams.len() > 1
        || !streams
            .iter()
            .all(|line| line.contains("SftpSession::new("))
    {
        findings.push(format!(
            "{rel}: into_stream( is allowed once, as the argument of SftpSession::new( (R2)"
        ));
    }
    // R3, wire half (the `command:` checks are with the tokens above)
    if text.matches(".exec(").count() != 1 || !text.contains(".exec(true, command)") {
        findings.push(format!(
            "{rel}: exactly one exec call is allowed, `.exec(true, command)` (R3)"
        ));
    }
    let subsystems: Vec<&str> = text
        .lines()
        .filter(|line| line.contains("request_subsystem("))
        .collect();
    if subsystems.len() != 1 || !subsystems.iter().all(|line| line.contains("\"sftp\"")) {
        findings.push(format!(
            "{rel}: exactly one request_subsystem( call, for \"sftp\", is allowed (R3)"
        ));
    }
    findings
}

/// What `ssh/wire.rs` names, outside its `#[cfg(test)]` items and attributes.
#[derive(Default)]
struct WireUse {
    /// Names directly before a `(` (or a turbofish and a `(`): calls, constructors, tuple
    /// patterns. Function definitions and Rust keywords are left out.
    calls: BTreeSet<String>,
    /// Names directly before `!` and a group.
    macros: BTreeSet<String>,
    /// `OpenFlags` somewhere other than a `use` item or a lone `OpenFlags::READ` argument.
    open_flags_other_than_read: bool,
    /// `command: &'static str` (R3).
    static_commands: usize,
    /// `command:` followed by any other type (R3).
    other_commands: usize,
    /// Names the SSH crates' `use` items bring in (plus `russh` and `russh_sftp`), filled
    /// before the walk.
    russh: BTreeSet<String>,
    /// `<item> exposes <name>`: a `pub` item whose signature names one of `russh`.
    exposed: BTreeSet<String>,
    /// `pub use` items.
    reexports: usize,
    /// Modules declared outside the tests.
    modules: BTreeSet<String>,
    /// `)(` and `](`: a call of a computed value.
    value_calls: usize,
    /// Paths into the SSH crates ending in a lower-case (function) name that is not called.
    fn_pointers: BTreeSet<String>,
    /// `<item> names <type>`: a type outside `TYPE_ALLOW` in a `pub` signature or a trait impl.
    foreign_types: BTreeSet<String>,
    /// `<trait> for <type>`: impls of `FORBIDDEN_IMPLS`.
    forbidden_impls: BTreeSet<String>,
    /// SSH names in impl headers (other than the SSH client handler's own impl).
    ssh_impl_headers: BTreeSet<String>,
}

/// Adds to `names` every top-level `type` alias of `ssh/wire.rs` whose right-hand side names one
/// of them (repeated until nothing changes, so an alias of an alias counts too).
fn resolve_ssh_aliases(stream: &TokenStream, names: &mut BTreeSet<String>) {
    let trees: Vec<TokenTree> = stream.clone().into_iter().collect();
    let mut aliases: Vec<(String, Vec<String>)> = Vec::new();
    for (i, tree) in trees.iter().enumerate() {
        let TokenTree::Ident(keyword) = tree else {
            continue;
        };
        if ident_name(keyword) != "type" {
            continue;
        }
        let Some(TokenTree::Ident(name)) = trees.get(i + 1) else {
            continue;
        };
        let mut rhs = Vec::new();
        let mut seen_equals = false;
        for tree in trees.iter().skip(i + 2) {
            match tree {
                TokenTree::Punct(p) if p.as_char() == ';' => break,
                TokenTree::Punct(p) if p.as_char() == '=' => seen_equals = true,
                _ if seen_equals => {
                    let mut flat = Vec::new();
                    super::flatten(std::iter::once(tree.clone()).collect(), &mut flat);
                    rhs.extend(
                        flat.into_iter()
                            .map(|t| t.strip_prefix("r#").map(str::to_owned).unwrap_or(t)),
                    );
                }
                _ => {}
            }
        }
        aliases.push((ident_name(name), rhs));
    }
    loop {
        let before = names.len();
        for (name, rhs) in &aliases {
            if rhs.iter().any(|t| names.contains(t)) {
                names.insert(name.clone());
            }
        }
        if names.len() == before {
            break;
        }
    }
}

/// A token of a flattened signature: identifiers and punctuation, with group boundaries.
#[derive(Clone, PartialEq)]
enum Tok {
    Ident(String),
    Punct(char),
    Open,
    Close,
}

/// Appends the tokens of `stream` to `out`, groups included between `Open` and `Close`.
fn push_tokens(stream: TokenStream, out: &mut Vec<Tok>) {
    for tree in stream {
        match tree {
            TokenTree::Group(group) => {
                out.push(Tok::Open);
                push_tokens(group.stream(), out);
                out.push(Tok::Close);
            }
            TokenTree::Ident(ident) => out.push(Tok::Ident(ident_name(&ident))),
            TokenTree::Punct(punct) => out.push(Tok::Punct(punct.as_char())),
            TokenTree::Literal(_) => {}
        }
    }
}

/// The name and the type names of the item (or field) whose signature starts at
/// `trees[start]`: up to its body (a brace group), its `;`, a `,` outside angle brackets (the
/// end of a field), or a `=` outside angle brackets (a constant's value; an alias's right-hand
/// side is part of its signature). A type name is an identifier that is not a keyword, a
/// lifetime, a name before `:` (a parameter, field or generic) or a path segment before `::`.
fn signature_types(trees: &[TokenTree], start: usize) -> (String, Vec<String>) {
    let mut toks = Vec::new();
    let mut depth = 0usize;
    let mut alias = false;
    let mut i = start;
    while let Some(tree) = trees.get(i) {
        match tree {
            TokenTree::Group(group) if group.delimiter() == Delimiter::Brace => break,
            TokenTree::Group(group) => {
                toks.push(Tok::Open);
                push_tokens(group.stream(), &mut toks);
                toks.push(Tok::Close);
            }
            TokenTree::Punct(p) if p.as_char() == ';' => break,
            TokenTree::Punct(p) if p.as_char() == ',' && depth == 0 => break,
            TokenTree::Punct(p) if p.as_char() == '=' && depth == 0 && !alias => break,
            TokenTree::Punct(p) => {
                let arrow = matches!(trees.get(i.wrapping_sub(1)), Some(TokenTree::Punct(q)) if q.as_char() == '-' && q.spacing() == Spacing::Joint);
                match p.as_char() {
                    '<' => depth += 1,
                    '>' if !arrow => depth = depth.saturating_sub(1),
                    _ => {}
                }
                toks.push(Tok::Punct(p.as_char()));
            }
            TokenTree::Ident(ident) => {
                let name = ident_name(ident);
                if name == "type" {
                    alias = true;
                }
                toks.push(Tok::Ident(name));
            }
            TokenTree::Literal(_) => {}
        }
        i += 1;
    }
    let lifetime = |k: usize| k > 0 && toks.get(k - 1) == Some(&Tok::Punct('\''));
    let before = |k: usize, c: char| toks.get(k + 1) == Some(&Tok::Punct(c));
    // The item's name: after an item keyword, or a leading field name before `:`; a tuple
    // field has none.
    let keyword = toks.iter().enumerate().position(|(k, t)| {
        matches!(t, Tok::Ident(w) if ITEM_KEYWORDS.contains(&w.as_str())) && !lifetime(k)
    });
    let name_at = match keyword {
        Some(k) => Some(k + 1),
        None => toks
            .iter()
            .enumerate()
            .find(|(k, t)| {
                matches!(t, Tok::Ident(w) if !NOT_TYPES.contains(&w.as_str())) && !lifetime(*k)
            })
            .map(|(k, _)| k)
            .filter(|k| before(*k, ':')),
    };
    let name = match name_at.and_then(|k| toks.get(k)) {
        Some(Tok::Ident(name)) => name.clone(),
        _ => String::new(),
    };
    (name, type_names(&toks, name_at))
}

/// The type names among `toks` (skipping the token at `skip`, an item's own name): identifiers
/// that are not keywords, lifetimes, names before `:` or `=`, or path segments before `::`.
fn type_names(toks: &[Tok], skip: Option<usize>) -> Vec<String> {
    let lifetime = |k: usize| k > 0 && toks.get(k - 1) == Some(&Tok::Punct('\''));
    let before = |k: usize, c: char| toks.get(k + 1) == Some(&Tok::Punct(c));
    toks.iter()
        .enumerate()
        .filter_map(|(k, t)| match t {
            Tok::Ident(w)
                if Some(k) != skip
                    && !NOT_TYPES.contains(&w.as_str())
                    && !lifetime(k)
                    && !before(k, ':')
                    && !before(k, '=') =>
            {
                Some(w.clone())
            }
            _ => None,
        })
        .collect()
}

/// For the `pub` item whose signature starts at `trees[start]`, if it is an enum: each variant
/// with a payload, as (variant, payload type names). A variant is as public as its enum, so its
/// tuple or struct payload is part of the public surface. Variant attributes are skipped.
fn enum_payload_types(trees: &[TokenTree], start: usize) -> Vec<(String, Vec<String>)> {
    let mut is_enum = false;
    let mut body = None;
    for tree in trees.iter().skip(start) {
        match tree {
            TokenTree::Ident(ident) if ident_name(ident) == "enum" => is_enum = true,
            TokenTree::Group(group) if group.delimiter() == Delimiter::Brace => {
                body = Some(group.stream());
                break;
            }
            TokenTree::Punct(p) if p.as_char() == ';' => break,
            _ => {}
        }
    }
    let (true, Some(body)) = (is_enum, body) else {
        return Vec::new();
    };
    let variants: Vec<TokenTree> = body.into_iter().collect();
    let mut payloads = Vec::new();
    for (k, tree) in variants.iter().enumerate() {
        let TokenTree::Group(group) = tree else {
            continue;
        };
        if group.delimiter() == Delimiter::Bracket {
            // A variant attribute.
            continue;
        }
        let variant = match k.checked_sub(1).and_then(|p| variants.get(p)) {
            Some(TokenTree::Ident(ident)) => ident_name(ident),
            _ => String::new(),
        };
        let mut toks = Vec::new();
        push_tokens(group.stream(), &mut toks);
        payloads.push((variant, type_names(&toks, None)));
    }
    payloads
}

/// Checks the `impl` item at `trees[at]`: no conversion-style trait, no SSH name in its header
/// (except the SSH client handler's own `impl client::Handler for Client`), and for any other
/// trait impl, only allowed types in its associated types and method signatures.
fn check_impl(trees: &[TokenTree], at: usize, used: &mut WireUse) {
    let mut header = Vec::new();
    let mut body = None;
    for tree in trees.iter().skip(at + 1) {
        match tree {
            TokenTree::Group(group) if group.delimiter() == Delimiter::Brace => {
                body = Some(group.stream());
                break;
            }
            other => header.push(other.clone()),
        }
    }
    // Split at a depth-0 `for`: the trait before it, the self type after it.
    let mut depth = 0usize;
    let mut trait_part = Vec::new();
    let mut self_part = Vec::new();
    let mut in_self = false;
    for (k, tree) in header.iter().enumerate() {
        match tree {
            TokenTree::Punct(p) if p.as_char() == '<' => depth += 1,
            TokenTree::Punct(p) if p.as_char() == '>' => {
                let arrow = matches!(header.get(k.wrapping_sub(1)), Some(TokenTree::Punct(q)) if q.as_char() == '-' && q.spacing() == Spacing::Joint);
                if !arrow {
                    depth = depth.saturating_sub(1);
                }
            }
            TokenTree::Ident(ident) if depth == 0 => {
                let name = ident_name(ident);
                if name == "for" {
                    in_self = true;
                } else if in_self {
                    self_part.push(name);
                } else {
                    trait_part.push(name);
                }
            }
            _ => {}
        }
    }
    if !in_self {
        // An inherent impl: its items carry their own `pub` and are checked as such.
        return;
    }
    let trait_name = trait_part.last().cloned().unwrap_or_default();
    let self_name = self_part.first().cloned().unwrap_or_default();
    if FORBIDDEN_IMPLS.contains(&trait_name.as_str()) {
        used.forbidden_impls
            .insert(format!("{trait_name} for {self_name}"));
    }
    if trait_part == ["client", "Handler"] && self_part == ["Client"] {
        // The SSH client handler wire.rs needs; `Client` is private to wire.rs.
        return;
    }
    let mut header_names = Vec::new();
    super::flatten(header.into_iter().collect(), &mut header_names);
    for name in header_names {
        let name = name.strip_prefix("r#").map(str::to_owned).unwrap_or(name);
        if used.russh.contains(&name) {
            used.ssh_impl_headers.insert(name);
        }
    }
    let Some(body) = body else {
        return;
    };
    let items: Vec<TokenTree> = body.into_iter().collect();
    for (k, tree) in items.iter().enumerate() {
        let TokenTree::Ident(ident) = tree else {
            continue;
        };
        if !matches!(ident_name(ident).as_str(), "type" | "fn" | "const") {
            continue;
        }
        let (item, types) = signature_types(&items, k);
        for ty in types.iter().filter(|t| !TYPE_ALLOW.contains(&t.as_str())) {
            used.foreign_types.insert(format!(
                "impl {trait_name} for {self_name}: {item} names {ty}"
            ));
        }
    }
}

/// Whether the `impl` at `trees[at]` starts an item (not `impl Trait` in a type).
fn starts_item(trees: &[TokenTree], at: usize) -> bool {
    match at.checked_sub(1).and_then(|k| trees.get(k)) {
        None => true,
        Some(TokenTree::Group(group)) => {
            matches!(group.delimiter(), Delimiter::Brace | Delimiter::Bracket)
        }
        Some(TokenTree::Punct(p)) => p.as_char() == ';',
        Some(TokenTree::Ident(ident)) => ident_name(ident) == "unsafe",
        Some(TokenTree::Literal(_)) => false,
    }
}

/// The names `use` items of `russh` and `russh_sftp` bring into `ssh/wire.rs` (path segments,
/// leaves and aliases), plus the two crate names.
fn russh_imports(stream: TokenStream) -> BTreeSet<String> {
    let mut names: BTreeSet<String> = ["russh", "russh_sftp"].map(str::to_owned).into();
    let trees: Vec<TokenTree> = stream.into_iter().collect();
    let mut i = 0;
    while let Some(tree) = trees.get(i) {
        match tree {
            TokenTree::Ident(ident) if ident_name(ident) == "use" => {
                let mut item = Vec::new();
                i += 1;
                while let Some(tree) = trees.get(i) {
                    if matches!(tree, TokenTree::Punct(p) if p.as_char() == ';') {
                        break;
                    }
                    item.push(tree.clone());
                    i += 1;
                }
                let mut flat = Vec::new();
                super::flatten(item.into_iter().collect(), &mut flat);
                let idents: Vec<String> = flat
                    .into_iter()
                    .filter(|t| t.starts_with(|c: char| c.is_alphabetic() || c == '_'))
                    .map(|t| t.strip_prefix("r#").map(str::to_owned).unwrap_or(t))
                    .collect();
                if idents
                    .first()
                    .is_some_and(|first| first == "russh" || first == "russh_sftp")
                {
                    names.extend(
                        idents
                            .into_iter()
                            .filter(|t| !matches!(t.as_str(), "as" | "self" | "super" | "crate")),
                    );
                }
            }
            TokenTree::Group(group) => names.extend(russh_imports(group.stream())),
            _ => {}
        }
        i += 1;
    }
    names
}

/// For the `pub` at `trees[at]`: where the item after its visibility starts.
fn after_visibility(trees: &[TokenTree], at: usize) -> usize {
    match trees.get(at + 1) {
        Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Parenthesis => at + 2,
        _ => at + 1,
    }
}

/// The identifiers of a `pub` item's signature starting at `trees[start]`: up to its body (a
/// brace group), its `;`, or a `,` outside angle brackets (the end of a field). Parenthesis
/// and bracket groups (parameters, tuple fields, array types) are included.
fn signature_idents(trees: &[TokenTree], start: usize) -> Vec<String> {
    let mut idents = Vec::new();
    let mut depth = 0usize;
    let mut i = start;
    while let Some(tree) = trees.get(i) {
        match tree {
            TokenTree::Group(group) if group.delimiter() == Delimiter::Brace => break,
            TokenTree::Group(group) => {
                let mut flat = Vec::new();
                super::flatten(group.stream(), &mut flat);
                idents.extend(flat);
            }
            TokenTree::Punct(p) if p.as_char() == ';' => break,
            TokenTree::Punct(p) if p.as_char() == ',' && depth == 0 => break,
            TokenTree::Punct(p) if p.as_char() == '<' => depth += 1,
            TokenTree::Punct(p) if p.as_char() == '>' => {
                let arrow = matches!(trees.get(i.wrapping_sub(1)), Some(TokenTree::Punct(q)) if q.as_char() == '-' && q.spacing() == Spacing::Joint);
                if !arrow {
                    depth = depth.saturating_sub(1);
                }
            }
            TokenTree::Ident(ident) => idents.push(ident_name(ident)),
            _ => {}
        }
        i += 1;
    }
    idents
        .into_iter()
        .map(|t| t.strip_prefix("r#").map(str::to_owned).unwrap_or(t))
        .collect()
}

/// The name of a `pub` item from its signature identifiers (the first one that is not a
/// keyword), or `pub use` for a re-export.
fn item_name(idents: &[String]) -> String {
    const ITEM_WORDS: [&str; 11] = [
        "async", "const", "enum", "extern", "fn", "mut", "static", "struct", "trait", "type",
        "unsafe",
    ];
    if idents.first().is_some_and(|first| first == "use") {
        return "pub use".to_owned();
    }
    idents
        .iter()
        .find(|t| !ITEM_WORDS.contains(&t.as_str()))
        .cloned()
        .unwrap_or_default()
}

/// Whether `name` is a function-style (lower-case) name.
fn lower_case(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
}

/// For a path starting at `trees[at]` with a name from `russh`: every lower-case segment after a
/// `::` that is neither called nor continued by another `::` (a function used as a value).
fn uncalled_russh_paths(trees: &[TokenTree], at: usize) -> Vec<String> {
    let punct =
        |i: usize, c: char| matches!(trees.get(i), Some(TokenTree::Punct(p)) if p.as_char() == c);
    let ident = |i: usize| match trees.get(i) {
        Some(TokenTree::Ident(id)) => Some(ident_name(id)),
        _ => None,
    };
    let mut found = Vec::new();
    let mut path = ident(at).unwrap_or_default();
    let mut j = at;
    while punct(j + 1, ':') && punct(j + 2, ':') {
        let Some(segment) = ident(j + 3) else {
            break;
        };
        path.push_str("::");
        path.push_str(&segment);
        let seg = j + 3;
        let called = matches!(trees.get(seg + 1), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis)
            || turbofish_call(trees, seg + 1);
        let continued = punct(seg + 1, ':') && punct(seg + 2, ':') && ident(seg + 3).is_some();
        if lower_case(&segment) && !called && !continued {
            found.push(path.clone());
        }
        j = seg;
    }
    found
}

/// Whether the brace group at `trees[at]` is an enum's body: an `enum` keyword comes before it
/// in the same item (after its name and any generics).
fn enum_body(trees: &[TokenTree], at: usize) -> bool {
    for k in (0..at).rev() {
        match trees.get(k) {
            Some(TokenTree::Ident(ident)) if ident_name(ident) == "enum" => return true,
            Some(TokenTree::Punct(p)) if p.as_char() == ';' => return false,
            Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Brace => return false,
            _ => {}
        }
    }
    false
}

/// Walks one token stream for `WireUse`. `in_use` is true inside a `use` item; `variants` is
/// true in an enum body, where a name before `(` defines a tuple variant instead of calling.
fn wire_use(stream: TokenStream, in_use: bool, variants: bool, used: &mut WireUse) {
    let trees: Vec<TokenTree> = stream.into_iter().collect();
    let mut i = 0;
    let mut in_use_item = in_use;
    while let Some(tree) = trees.get(i) {
        match tree {
            TokenTree::Punct(punct) if punct.as_char() == '#' => {
                let inner =
                    matches!(trees.get(i + 1), Some(TokenTree::Punct(p)) if p.as_char() == '!');
                let at = if inner { i + 2 } else { i + 1 };
                if let Some(TokenTree::Group(group)) = trees.get(at)
                    && group.delimiter() == Delimiter::Bracket
                {
                    let attribute: String = group.stream().to_string().split_whitespace().collect();
                    i = if attribute == "cfg(test)" && !inner {
                        skip_item(&trees, at + 1)
                    } else {
                        at + 1
                    };
                    continue;
                }
            }
            TokenTree::Punct(punct) if punct.as_char() == ';' => in_use_item = in_use,
            TokenTree::Ident(ident) => {
                let name = ident_name(ident);
                let path_start = i == 0
                    || !matches!(trees.get(i - 1), Some(TokenTree::Punct(p)) if p.as_char() == ':');
                if name == "pub" {
                    let start = after_visibility(&trees, i);
                    let reexport = matches!(trees.get(start), Some(TokenTree::Ident(u)) if ident_name(u) == "use");
                    if reexport {
                        used.reexports += 1;
                    }
                    let signature = signature_idents(&trees, start);
                    let item = item_name(&signature);
                    for exposed in signature.iter().filter(|t| used.russh.contains(*t)) {
                        used.exposed.insert(format!("{item} exposes {exposed}"));
                    }
                    if !reexport {
                        let (item, types) = signature_types(&trees, start);
                        for ty in types.iter().filter(|t| !TYPE_ALLOW.contains(&t.as_str())) {
                            used.foreign_types.insert(format!("{item} names {ty}"));
                        }
                        for (variant, types) in enum_payload_types(&trees, start) {
                            for ty in types.iter().filter(|t| !TYPE_ALLOW.contains(&t.as_str())) {
                                used.foreign_types
                                    .insert(format!("{item}::{variant} names {ty}"));
                            }
                        }
                    }
                } else if name == "impl" && !in_use_item && starts_item(&trees, i) {
                    check_impl(&trees, i, used);
                } else if name == "mod" {
                    let module = match trees.get(i + 1) {
                        Some(TokenTree::Ident(m)) => ident_name(m),
                        _ => String::new(),
                    };
                    used.modules.insert(module);
                } else if path_start && !in_use_item && used.russh.contains(&name) {
                    used.fn_pointers.extend(uncalled_russh_paths(&trees, i));
                }
                if name == "use" {
                    in_use_item = true;
                } else if name == "OpenFlags" && !in_use_item && !lone_read_argument(&trees, i) {
                    used.open_flags_other_than_read = true;
                } else if name == "command" && typed(&trees, i) {
                    if static_str(&trees, i + 2) {
                        used.static_commands += 1;
                    } else {
                        used.other_commands += 1;
                    }
                }
                // A definition, not a call: a name after an item keyword (`fn f(`, a tuple
                // `struct S(`), or a tuple variant in an enum body.
                let after_fn = variants
                    || (i > 0
                        && matches!(trees.get(i - 1), Some(TokenTree::Ident(p)) if ITEM_KEYWORDS.contains(&ident_name(p).as_str())));
                let keyword = RUST_KEYWORDS.contains(&name.as_str());
                match trees.get(i + 1) {
                    Some(TokenTree::Group(group))
                        if group.delimiter() == Delimiter::Parenthesis && !after_fn && !keyword =>
                    {
                        used.calls.insert(name);
                    }
                    Some(TokenTree::Punct(p))
                        if p.as_char() == '!'
                            && matches!(trees.get(i + 2), Some(TokenTree::Group(_))) =>
                    {
                        used.macros.insert(name);
                    }
                    Some(TokenTree::Punct(p))
                        if p.as_char() == ':'
                            && !after_fn
                            && !keyword
                            && turbofish_call(&trees, i + 1) =>
                    {
                        used.calls.insert(name);
                    }
                    _ => {}
                }
            }
            TokenTree::Group(group) => {
                // `)(` or `](`: the callee is computed, so no name reaches the allow-list.
                let computed_callee = group.delimiter() != Delimiter::Brace
                    && matches!(trees.get(i + 1), Some(TokenTree::Group(next)) if next.delimiter() == Delimiter::Parenthesis);
                if computed_callee {
                    used.value_calls += 1;
                }
                let enum_variants = group.delimiter() == Delimiter::Brace && enum_body(&trees, i);
                wire_use(group.stream(), in_use_item, enum_variants, used);
            }
            _ => {}
        }
        i += 1;
    }
}

/// The index after the item that starts at `start` (attributes already skipped): through its
/// first brace group, or its `;`.
fn skip_item(trees: &[TokenTree], start: usize) -> usize {
    let mut i = start;
    while let Some(tree) = trees.get(i) {
        i += 1;
        match tree {
            TokenTree::Group(group) if group.delimiter() == Delimiter::Brace => break,
            TokenTree::Punct(punct) if punct.as_char() == ';' => break,
            _ => {}
        }
    }
    i
}

/// Whether `trees[at..]` is `::<…>(` (a call with a turbofish).
fn turbofish_call(trees: &[TokenTree], at: usize) -> bool {
    let punct =
        |i: usize, c: char| matches!(trees.get(i), Some(TokenTree::Punct(p)) if p.as_char() == c);
    if !(punct(at, ':') && punct(at + 1, ':') && punct(at + 2, '<')) {
        return false;
    }
    let mut depth = 0usize;
    let mut i = at + 2;
    while let Some(tree) = trees.get(i) {
        if let TokenTree::Punct(p) = tree {
            let arrow = p.as_char() == '>'
                && matches!(trees.get(i.wrapping_sub(1)), Some(TokenTree::Punct(q)) if q.as_char() == '-' && q.spacing() == Spacing::Joint);
            match p.as_char() {
                '<' => depth += 1,
                '>' if !arrow => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return matches!(trees.get(i + 1), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis);
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    false
}

/// Whether the `OpenFlags` at `trees[at]` is `OpenFlags::READ` standing alone as an argument:
/// followed by `,` or the end of its group, and not preceded by an operator.
fn lone_read_argument(trees: &[TokenTree], at: usize) -> bool {
    let punct =
        |i: usize, c: char| matches!(trees.get(i), Some(TokenTree::Punct(p)) if p.as_char() == c);
    let read = matches!(trees.get(at + 3), Some(TokenTree::Ident(i)) if ident_name(i) == "READ");
    let ends = trees.get(at + 4).is_none() || punct(at + 4, ',');
    let starts = at == 0 || punct(at - 1, ',');
    punct(at + 1, ':') && punct(at + 2, ':') && read && ends && starts
}

/// Whether the identifier at `trees[at]` is followed by a single `:` (a type or field, not a
/// `::` path) and is not itself the end of a path.
fn typed(trees: &[TokenTree], at: usize) -> bool {
    let single_colon = matches!(trees.get(at + 1), Some(TokenTree::Punct(p)) if p.as_char() == ':' && p.spacing() == Spacing::Alone);
    let after_path =
        at > 0 && matches!(trees.get(at - 1), Some(TokenTree::Punct(p)) if p.as_char() == ':');
    single_colon && !after_path
}

/// Whether `trees[at..]` is `&'static str`.
fn static_str(trees: &[TokenTree], at: usize) -> bool {
    let punct =
        |i: usize, c: char| matches!(trees.get(i), Some(TokenTree::Punct(p)) if p.as_char() == c);
    let ident = |i: usize, s: &str| matches!(trees.get(i), Some(TokenTree::Ident(id)) if id == s);
    punct(at, '&') && punct(at + 1, '\'') && ident(at + 2, "static") && ident(at + 3, "str")
}

/// An identifier's text without a raw `r#` prefix.
fn ident_name(ident: &proc_macro2::Ident) -> String {
    let name = ident.to_string();
    name.strip_prefix("r#").map(str::to_owned).unwrap_or(name)
}

/// Whether `word` occurs in `text` as a whole identifier.
fn contains_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + word.len()..].chars().next();
        let ident = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        !ident(before) && !ident(after)
    })
}

/// R1: whether `text` names an SSH crate as an identifier (a raw `r#` identifier included).
/// Comments, doc comments and string literals are not identifiers, so they do not count. A
/// file that does not tokenise counts as naming one (fail closed; A1's token rules report it as
/// an error too).
fn names_ssh_crate(text: &str) -> bool {
    let Ok(tokens) = text.parse::<TokenStream>() else {
        return true;
    };
    let mut flat = Vec::new();
    super::flatten(tokens, &mut flat);
    flat.iter().any(|token| {
        let token = token.strip_prefix("r#").unwrap_or(token);
        token == "russh" || token == "russh_sftp"
    })
}

/// R5: what is wrong with the command-line region `region` (its lines joined), one phrase per
/// problem. The region is read twice: as raw text (comments and Rust included), and as the
/// unescaped contents of each string literal in it, where a literal's start is the start of a
/// command.
fn shell_problems(region: &str) -> Vec<String> {
    let mut problems = BTreeSet::new();
    let mut texts = vec![region.to_owned()];
    texts.extend(string_literals(region));
    for text in &texts {
        for fragment in SHELL_FRAGMENTS {
            if text.contains(fragment) {
                problems.insert(format!("contains {fragment:?}"));
            }
        }
        if lone_pipe(text) {
            problems.insert("pipes into another program (a lone |)".to_owned());
        }
        for word in command_words(text) {
            let forbidden = SHELL_COMMANDS.contains(&word.as_str())
                || SHELL_COMMAND_PREFIXES
                    .iter()
                    .any(|prefix| word.starts_with(prefix));
            if forbidden {
                problems.insert(format!("runs {word:?}"));
            }
        }
    }
    problems.into_iter().collect()
}

/// Whether `text` has a `|` that is not part of `||`.
fn lone_pipe(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.iter().enumerate().any(|(i, b)| {
        *b == b'|' && bytes.get(i + 1) != Some(&b'|') && (i == 0 || bytes.get(i - 1) != Some(&b'|'))
    })
}

/// The words of `text` that the shell would run as a program, path stripped (`/bin/rm` gives
/// `rm`). Quotes and backslashes are removed first; a command starts at the beginning, after a
/// newline, `;`, `&`, `|`, `(`, backtick or `{`, after a shell keyword (`do`, `then`, …), after
/// variable assignments, and after find's `-exec`.
fn command_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut at_command = true;
    let mut word = String::new();
    for c in text.chars() {
        match c {
            '"' | '\'' | '\\' => {}
            ';' | '&' | '|' | '(' | '`' | '{' | '\n' => {
                take_word(&mut word, &mut at_command, &mut words);
                at_command = true;
            }
            ')' | '}' => take_word(&mut word, &mut at_command, &mut words),
            c if c.is_whitespace() => take_word(&mut word, &mut at_command, &mut words),
            c => word.push(c),
        }
    }
    take_word(&mut word, &mut at_command, &mut words);
    words
}

/// Ends the current word of `command_words`.
fn take_word(word: &mut String, at_command: &mut bool, words: &mut Vec<String>) {
    if word.is_empty() {
        return;
    }
    let text = std::mem::take(word);
    if *at_command {
        if text == "for" || text == "case" {
            // A loop variable or a case word follows, not a program.
            *at_command = false;
        } else if SHELL_KEYWORDS.contains(&text.as_str()) {
            // The next word is a command again.
        } else if text.contains('=') && !text.starts_with('=') {
            // An assignment: the program, if any, comes next.
        } else {
            words.push(text.rsplit('/').next().unwrap_or_default().to_owned());
            *at_command = false;
        }
    } else if FIND_EXEC.contains(&text.as_str()) {
        *at_command = true;
    }
}

/// The unescaped contents of the string literals in `text` (Rust syntax; `//` comments outside
/// a literal are skipped).
fn string_literals(text: &str) -> Vec<String> {
    let mut literals = Vec::new();
    let mut chars = text.chars().peekable();
    let mut current: Option<String> = None;
    while let Some(c) = chars.next() {
        match current.as_mut() {
            None => match c {
                '"' => current = Some(String::new()),
                '/' if chars.peek() == Some(&'/') => {
                    for rest in chars.by_ref() {
                        if rest == '\n' {
                            break;
                        }
                    }
                }
                _ => {}
            },
            Some(literal) => match c {
                '"' => literals.extend(current.take()),
                '\\' => match chars.next() {
                    Some('n') => literal.push('\n'),
                    Some('r') => literal.push('\r'),
                    Some('t') => literal.push('\t'),
                    Some('0') => literal.push('\0'),
                    Some('\n') => {
                        // A line continuation: the newline and the next line's indent vanish.
                        while chars.peek().is_some_and(|c| c.is_whitespace()) {
                            chars.next();
                        }
                    }
                    Some('x') => {
                        let hex: String = chars.by_ref().take(2).collect();
                        literal.extend(u8::from_str_radix(&hex, 16).ok().map(char::from));
                    }
                    Some('u') => {
                        let mut hex = String::new();
                        for c in chars.by_ref() {
                            match c {
                                '{' => {}
                                '}' => break,
                                c => hex.push(c),
                            }
                        }
                        literal.extend(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32));
                    }
                    Some(other) => literal.push(other),
                    None => {}
                },
                c => literal.push(c),
            },
        }
    }
    literals.extend(current);
    literals
}

/// R5 for the build script: every text that can reach a generated command line must sit in the
/// scanned region. Outside it, every string literal may hold only format placeholders, spaces
/// and colons (`placeholder_only`); anywhere in the script, `build_token_problems` refuses
/// modules, `#[path]`, text-making macros, byte and C strings, char literals other than the
/// path characters, and reads of any input but the data file and `OUT_DIR`. One phrase per
/// problem.
fn build_script_problems(text: &str) -> Vec<String> {
    let outside = outside_regions(text);
    let mut problems = BTreeSet::new();
    for literal in string_literals(&outside) {
        if !placeholder_only(&literal) {
            let shown: String = literal.chars().take(40).collect();
            problems.insert(format!(
                "a string literal outside the command-line region holds text: {shown:?}"
            ));
        }
    }
    match text.parse::<TokenStream>() {
        Ok(stream) => build_token_problems(stream, &mut problems),
        Err(_) => {
            problems.insert("cannot be read as Rust tokens".to_owned());
        }
    }
    problems.into_iter().collect()
}

/// R5 for the backup set: the gate checks every root itself, with the build script's rules (the
/// character set `[A-Za-z0-9._/-]`, 1-64 bytes, relative, no empty component, none made only
/// of dots, none starting with `-`; never `var` or `boot` or anything on, above or below them;
/// never in `dev`, `proc` or `sys`; no root inside another) and R5's fragments. So a root that
/// reaches a command line has been checked here, whatever the build script's own code accepts.
/// One phrase per problem.
fn backup_set_problems(text: &str) -> Vec<String> {
    let table: toml::Table = match text.parse() {
        Ok(table) => table,
        Err(_) => return vec!["is not TOML".to_owned()],
    };
    let mut problems = Vec::new();
    if table.keys().any(|key| key != "roots") {
        problems.push("holds a key other than roots (only the key roots is allowed)".to_owned());
    }
    let Some(list) = table.get("roots").and_then(toml::Value::as_array) else {
        problems.push("roots must be an array of strings".to_owned());
        return problems;
    };
    if list.is_empty() {
        problems.push("lists no root".to_owned());
    }
    let mut roots = Vec::new();
    for value in list {
        let Some(root) = value.as_str() else {
            problems.push("holds a root that is not a string".to_owned());
            continue;
        };
        problems.extend(
            root_problems(root)
                .into_iter()
                .map(|why| format!("root {root:?} {why}")),
        );
        roots.push(root);
    }
    for (i, a) in roots.iter().enumerate() {
        for b in roots.iter().skip(i + 1) {
            if a == b || below(a, b) || below(b, a) {
                problems.push(format!("roots {a:?} and {b:?} overlap"));
            }
        }
    }
    problems
}

/// What is wrong with one backup root, by the build script's rules and R5's fragments.
fn root_problems(root: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let plain = root
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'));
    let parts = root
        .split('/')
        .all(|part| !part.is_empty() && !part.bytes().all(|b| b == b'.') && !part.starts_with('-'));
    if root.is_empty() || root.len() > 64 || !plain || !parts {
        problems.push("is not a plain relative path".to_owned());
    }
    let near = |never: &&str| root == *never || below(root, never) || below(never, root);
    if ["var", "boot"].iter().any(near) {
        problems.push("is var or boot or below them, where the boot partition lives".to_owned());
    }
    let inside = |fs: &&str| root == *fs || below(fs, root);
    if ["dev", "proc", "sys"].iter().any(inside) {
        problems.push("is in a kernel or device filesystem (dev, proc, sys)".to_owned());
    }
    // Spliced between slashes and spaces in a command line, as R5 reads it.
    let spliced = format!("/{root}/");
    for fragment in SHELL_FRAGMENTS {
        if spliced.contains(fragment) {
            problems.push(format!("contains {fragment:?}"));
        }
    }
    problems
}

/// True when `child` is below `parent`.
fn below(parent: &str, child: &str) -> bool {
    child
        .strip_prefix(parent)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// The char literals the build script may hold: path characters for its root checks. None of
/// them can redirect, chain, quote or substitute.
const BUILD_CHARS: [&str; 8] = ["'/'", "'.'", "'_'", "'-'", "b'/'", "b'.'", "b'_'", "b'-'"];

/// Names that read input (a file, a folder, the environment, the arguments, stdin, another
/// program, the network). The build script may call only `read_to_string(DATA)` and
/// `var(OUT_DIR)`.
const INPUT_READS: [&str; 14] = [
    "read",
    "read_dir",
    "read_link",
    "File",
    "OpenOptions",
    "var_os",
    "vars",
    "vars_os",
    "args",
    "args_os",
    "stdin",
    "Command",
    "TcpStream",
    "UnixStream",
];

/// The token rules of `build_script_problems`, over `stream` and every group in it.
fn build_token_problems(stream: TokenStream, problems: &mut BTreeSet<String>) {
    let trees: Vec<TokenTree> = stream.into_iter().collect();
    for (at, tree) in trees.iter().enumerate() {
        match tree {
            TokenTree::Ident(ident) => {
                let name = ident_name(ident);
                let next = trees.get(at + 1);
                let bang = matches!(next, Some(TokenTree::Punct(p)) if p.as_char() == '!');
                if bang && TEXT_MACROS.contains(&name.as_str()) {
                    problems.insert(format!("makes text with a macro: {name}!"));
                }
                if name == "mod" {
                    problems.insert(
                        "declares a module: its text would escape the scan (mod)".to_owned(),
                    );
                }
                let only = |argument: &str| {
                    matches!(next, Some(TokenTree::Group(group))
                        if group.delimiter() == Delimiter::Parenthesis
                            && group.stream().to_string() == argument)
                };
                let unexpected_read = (name == "read_to_string" && !only("DATA"))
                    || (name == "var" && !only("OUT_DIR"))
                    || INPUT_READS.contains(&name.as_str());
                if unexpected_read {
                    problems.insert(format!(
                        "reads input other than the data file and OUT_DIR: {name}"
                    ));
                }
            }
            TokenTree::Punct(punct) if punct.as_char() == '#' => {
                // `#[path = …]` or `#![path = …]`.
                let group = match (trees.get(at + 1), trees.get(at + 2)) {
                    (Some(TokenTree::Group(group)), _) => Some(group),
                    (Some(TokenTree::Punct(bang)), Some(TokenTree::Group(group)))
                        if bang.as_char() == '!' =>
                    {
                        Some(group)
                    }
                    _ => None,
                };
                let path = group.is_some_and(|group| {
                    group.delimiter() == Delimiter::Bracket
                        && matches!(group.stream().into_iter().next(),
                            Some(TokenTree::Ident(ident)) if ident_name(&ident) == "path")
                });
                if path {
                    problems.insert("uses #[path]: a module file would escape the scan".to_owned());
                }
            }
            TokenTree::Literal(literal) => {
                let repr = literal.to_string();
                let byte_or_c = ["b\"", "br\"", "br#", "c\"", "cr\"", "cr#"]
                    .iter()
                    .any(|prefix| repr.starts_with(prefix));
                if byte_or_c {
                    problems.insert(format!("holds a byte or C string: {repr}"));
                }
                let char_literal = repr.starts_with('\'') || repr.starts_with("b'");
                if char_literal && !BUILD_CHARS.contains(&repr.as_str()) {
                    problems.insert(format!(
                        "holds the char literal {repr} (only / . _ - are allowed)"
                    ));
                }
            }
            TokenTree::Group(group) => build_token_problems(group.stream(), problems),
            TokenTree::Punct(_) => {}
        }
    }
}

/// Macros that turn tokens, files or the environment into text, which no literal check sees.
const TEXT_MACROS: [&str; 7] = [
    "concat",
    "env",
    "include",
    "include_bytes",
    "include_str",
    "option_env",
    "stringify",
];

/// The lines of `text` outside every command-line region, markers excluded.
fn outside_regions(text: &str) -> String {
    let mut inside = false;
    let mut out = String::new();
    for line in text.lines() {
        match line.trim() {
            BEGIN => inside = true,
            END => inside = false,
            _ if inside => {}
            _ => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out
}

/// Whether `literal` is made only of format placeholders (`{}`, `{name}` or `{0}`, each with an
/// optional `:?` or `:#?`), spaces and colons. Colons separate a file name from an error in the
/// build script's messages; a colon cannot redirect, chain or start a program. Newlines, tabs
/// and every other character are refused: a separator between two scanned texts could start a
/// new command.
fn placeholder_only(literal: &str) -> bool {
    let mut rest = literal;
    loop {
        let Some(c) = rest.chars().next() else {
            return true;
        };
        if c == ' ' || c == ':' {
            rest = rest.get(1..).unwrap_or_default();
            continue;
        }
        let Some(open) = rest.strip_prefix('{') else {
            return false;
        };
        let Some((inner, after)) = open.split_once('}') else {
            return false;
        };
        let (argument, spec) = inner.split_once(':').unwrap_or((inner, ""));
        let named = argument
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
            && argument
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_');
        let numbered = argument.chars().all(|c| c.is_ascii_digit());
        if !(named || numbered) || !matches!(spec, "" | "?" | "#?") {
            return false;
        }
        rest = after;
    }
}

/// Lines between the command-line markers.
fn command_regions(text: &str) -> Vec<&str> {
    let mut inside = false;
    let mut lines = Vec::new();
    for line in text.lines() {
        match line.trim() {
            BEGIN => inside = true,
            END => inside = false,
            _ if inside => lines.push(line),
            _ => {}
        }
    }
    lines
}

/// (repo-relative path, text) of every `.rs` file under `crates/<product crate>/src`, plus the
/// pl-device build script.
fn product_sources(repo_root: &Path) -> Vec<(String, String)> {
    let mut files = Vec::new();
    let Ok(crates) = std::fs::read_dir(repo_root.join("crates")) else {
        return Vec::new();
    };
    for entry in crates.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if TEST_CRATES.contains(&name.as_str()) {
            continue;
        }
        rust_files(&entry.path().join("src"), &mut files);
    }
    files.push(repo_root.join(BUILD));
    files
        .into_iter()
        .filter_map(|path| {
            let text = std::fs::read_to_string(&path).ok()?;
            let rel = path
                .strip_prefix(repo_root)
                .ok()?
                .to_string_lossy()
                .replace('\\', "/");
            Some((rel, text))
        })
        .collect()
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD_WIRE: &str = "use russh::client;\nfn exec(command: &'static str) { channel.exec(true, command); }\nfn sftp() { channel.request_subsystem(true, \"sftp\"); }\n";
    const GOOD_SESSION: &str = "fn run() { self.conn.exec(template.command_line()); }\n";
    const GOOD_TEMPLATES: &str =
        "// BEGIN COMMAND LINES\nconst A: &str = \"cat /etc/version\";\n// END COMMAND LINES\n";

    fn repo(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let mut all = vec![
            ("crates/pl-device/src/ssh/wire.rs", GOOD_WIRE),
            ("crates/pl-device/src/ssh.rs", GOOD_SESSION),
            ("crates/pl-device/src/ssh/templates.rs", GOOD_TEMPLATES),
        ];
        for (path, text) in files {
            all.retain(|(p, _)| p != path);
            all.push((path, text));
        }
        for (path, text) in all {
            let full = dir.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, text).unwrap();
        }
        dir
    }

    fn rules(findings: &[String]) -> String {
        findings.join("\n")
    }

    /// The device findings for a repository whose `wire.rs` is `GOOD_WIRE` plus `extra`.
    fn wire_with(extra: &str) -> String {
        let text = format!("{GOOD_WIRE}{extra}\n");
        rules(&findings(
            repo(&[("crates/pl-device/src/ssh/wire.rs", &text)]).path(),
        ))
    }

    /// The R5 problems of a template file holding `line` as a string constant.
    fn template_problems(line: &str) -> Vec<String> {
        let escaped = line.replace('\\', "\\\\").replace('"', "\\\"");
        shell_problems(&format!("const A: &str = \"{escaped}\";"))
    }

    #[test]
    fn a_clean_tree_passes() {
        assert_eq!(findings(repo(&[]).path()), Vec::<String>::new());
    }

    #[test]
    fn the_real_tree_passes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        assert!(root.join(WIRE).exists(), "run from the repository");
        assert_eq!(findings(root), Vec::<String>::new());
    }

    #[test]
    fn the_hook_reports_each_line_as_a_tablet_readonly_finding() {
        let dir = repo(&[("crates/pl_bridge/src/device.rs", "use russh::client;\n")]);
        let found = check(dir.path());
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].file, "crates/pl_bridge/src/device.rs");
        assert_eq!(found[0].rule, "tablet-readonly");
        assert!(found[0].detail.ends_with("(R1)"), "{}", found[0].detail);
        assert!(check(repo(&[]).path()).is_empty());
    }

    #[test]
    fn a_repository_without_the_crate_passes() {
        assert!(findings(tempfile::tempdir().unwrap().path()).is_empty());
    }

    #[test]
    fn the_ssh_crates_are_confined_to_wire_rs() {
        let dir = repo(&[("crates/pl_bridge/src/device.rs", "use russh::client;\n")]);
        assert!(rules(&findings(dir.path())).contains("(R1)"));
        let dir = repo(&[("crates/pl-testkit/src/ssh.rs", "use russh::server;\n")]);
        assert!(findings(dir.path()).is_empty(), "test crates are skipped");
        let dir = repo(&[(
            "crates/pl_bridge/src/logging.rs",
            "// russh logs through the log crate\nfn f() { t.with_target(\"russh\", OFF).with_target(\"russh_sftp\", OFF); }\n",
        )]);
        assert!(
            findings(dir.path()).is_empty(),
            "comments and string literals do not count (CA12)"
        );
        let dir = repo(&[(
            "crates/pl_bridge/src/device.rs",
            "fn f() -> russh_sftp::client::SftpSession { todo!() }\n",
        )]);
        assert!(
            rules(&findings(dir.path())).contains("(R1)"),
            "a path through russh_sftp"
        );
        let dir = repo(&[("crates/pl_bridge/src/device.rs", "use r#russh::client;\n")]);
        assert!(
            rules(&findings(dir.path())).contains("(R1)"),
            "a raw identifier"
        );
    }

    #[test]
    fn write_calls_in_wire_rs_are_found() {
        for bad in [
            "OpenFlags::WRITE",
            "sftp.create(path)",
            "sftp.remove_file(p)",
            "channel.data(&b[..])",
            "channel.request_shell(true)",
            "h.channel_open_direct_streamlocal(p)",
            "channel.request_x11(true, false, a, b, 0)",
            "channel.agent_forward(true)",
            "channel.make_writer()",
        ] {
            let text = format!("{GOOD_WIRE}fn x() {{ {bad}; }}\n");
            let dir = repo(&[("crates/pl-device/src/ssh/wire.rs", &text)]);
            assert!(rules(&findings(dir.path())).contains("(R2)"), "{bad}");
        }
        let text = format!("{GOOD_WIRE}fn y() {{ channel.request_subsystem(true, \"other\"); }}\n");
        let dir = repo(&[("crates/pl-device/src/ssh/wire.rs", &text)]);
        assert!(
            rules(&findings(dir.path())).contains("(R3)"),
            "a second subsystem"
        );
    }

    /// Completeness: every write-capable or state-changing call of the pinned russh 0.65.4 and
    /// russh-sftp 4.0.0 (read from their sources: `channels/mod.rs`, `client/mod.rs`,
    /// `client/session.rs`, `client/fs/file.rs`, `client/rawsession.rs`), tokio's copy helpers
    /// and every way to build open flags other than `OpenFlags::READ`, is a finding.
    #[test]
    fn every_write_capable_call_of_the_pinned_crates_is_found() {
        let calls = [
            // russh Channel
            "channel.data(r)",
            "channel.data_bytes(b)",
            "channel.extended_data(1, r)",
            "channel.extended_data_bytes(1, b)",
            "channel.request_pty(true, t, 80, 24, 0, 0, &[])",
            "channel.request_shell(true)",
            "channel.set_env(true, a, b)",
            "channel.signal(s)",
            "channel.request_x11(true, false, a, b, 0)",
            "channel.agent_forward(true)",
            "channel.window_change(80, 24, 0, 0)",
            "channel.make_writer()",
            "channel.make_writer_ext(None)",
            "channel.split()",
            "channel.exit_status(0)",
            "channel.eof()",
            "channel.exec(true, command)",
            "channel.request_subsystem(true, \"sftp\")",
            "tokio::io::copy(&mut r, &mut channel.into_stream())",
            "let stream = channel.into_stream()",
            // russh client Handle
            "handle.data(id, b)",
            "handle.channel_open_x11(a, 1)",
            "handle.channel_open_direct_tcpip(a, 1, b, 2)",
            "handle.channel_open_direct_streamlocal(p)",
            "handle.tcpip_forward(a, 0)",
            "handle.cancel_tcpip_forward(a, 0)",
            "handle.streamlocal_forward(p)",
            "handle.cancel_streamlocal_forward(p)",
            "handle.send_global_request(r)",
            "handle.send_keepalive(true)",
            "handle.send_ping()",
            "handle.no_more_sessions()",
            "handle.hostkeys_prove(k)",
            "handle.rekey_soon()",
            "handle.authenticate_publickey(u, k)",
            "handle.authenticate_keyboard_interactive_start(u, None)",
            // russh-sftp SftpSession
            "sftp.create(p)",
            "sftp.write(p, d)",
            "sftp.open(p)",
            "sftp.open_with_flags_and_attributes(p, f, a)",
            "sftp.create_dir(p)",
            "sftp.remove_dir(p)",
            "sftp.remove_file(p)",
            "sftp.rename(a, b)",
            "sftp.posix_rename(a, b)",
            "sftp.hardlink(a, b)",
            "sftp.symlink(a, b)",
            "sftp.set_metadata(p, m)",
            "sftp.expand_path(p)",
            // russh-sftp File (AsyncWrite and its own methods)
            "file.write(b)",
            "file.write_all(b)",
            "file.write_all_buf(b)",
            "file.write_buf(b)",
            "file.write_vectored(b)",
            "file.flush()",
            "file.shutdown()",
            "file.set_len(0)",
            "file.set_metadata(m)",
            "file.sync_all()",
            // russh-sftp RawSftpSession
            "RawSftpSession::new(s)",
            "raw.setstat(p, a)",
            "raw.fsetstat(h, a)",
            "raw.mkdir(p, a)",
            "raw.rmdir(p)",
            "raw.remove(p)",
            "raw.extended(n, d)",
            "raw.fsync(h)",
            "raw.write_nowait(h, 0, d)",
            // tokio copies
            "tokio::io::copy(&mut a, &mut b)",
            "tokio::io::copy_bidirectional(&mut a, &mut b)",
            "tokio::io::copy_buf(&mut a, &mut b)",
            "f.collect::<Vec<u8>>()",
            // open flags other than a lone OpenFlags::READ
            "sftp.open_with_flags(p, OpenFlags::WRITE)",
            "sftp.open_with_flags(p, OpenFlags::READ | OpenFlags::WRITE)",
            "sftp.open_with_flags(p, OpenFlags::from_bits_truncate(2))",
            "sftp.open_with_flags(p, OpenFlags::from_bits_retain(2))",
            "sftp.open_with_flags(p, OpenFlags::all())",
            "sftp.open_with_flags(p, OpenFlags::READ.union(f))",
            "sftp.open_with_flags(p, !OpenFlags::READ)",
            "sftp.open_with_flags(p, x | OpenFlags::READ)",
            "let flags = OpenFlags::CREATE",
            "unsafe { std::mem::transmute::<u32, Flags>(2) }",
        ];
        for call in calls {
            let found = wire_with(&format!("fn x() {{ {call}; }}"));
            assert!(
                found.contains("(R2)") || found.contains("(R3)"),
                "not found: {call}\n{found}"
            );
        }
    }

    #[test]
    fn the_allow_list_ignores_tests_attributes_definitions_and_keywords() {
        let allowed = "#[cfg_attr(not(test), allow(dead_code))]\npub(crate) async fn read(x: u8) -> Result<(), DeviceError> { if (a) { return Ok(()); } match (a, b) { _ => Err(e) } }\nfn f() { let s = SftpSession::new(channel.into_stream()); s.open_with_flags(p, OpenFlags::READ); }\n#[cfg(test)]\nmod tests { fn t() { a.frobnicate(); } }\nuse russh_sftp::protocol::{OpenFlags, StatusCode};\n";
        assert_eq!(wire_with(allowed), "", "allowed constructs");
        assert!(wire_with("fn f() { a.frobnicate(); }").contains("calls frobnicate"));
        assert!(wire_with("fn f() { println!(\"x\"); }").contains("invokes println!"));
        assert!(
            wire_with("#[cfg(not(test))]\nfn f() { a.frobnicate(); }").contains("calls frobnicate"),
            "only cfg(test) items are skipped"
        );
    }

    /// Imports used by the round-2 samples, so the SSH crates' names are known to the rules.
    const SSH_IMPORTS: &str = "use russh::client::{self, Handle};\nuse russh::Channel;\nuse russh_sftp::client::SftpSession;\nuse russh_sftp::protocol::OpenFlags;\n";

    /// Call forms whose callee the allow-list cannot name (the re-review's samples): a call of
    /// a parenthesis or bracket, and a function of the SSH crates named without being called.
    #[test]
    fn call_forms_the_allow_list_cannot_attribute_are_found() {
        for (sample, expected) in [
            ("fn x() { (SftpSession::remove_file)(s, \"/x\"); }", "`)(`"),
            ("fn x() { (SftpSession::hardlink)(s, a, b); }", "`)(`"),
            ("fn x() { (Channel::data_bytes)(c, b); }", "`)(`"),
            (
                "fn x() { let f = [Channel::data_bytes]; f[0](c, b); }",
                "`](`",
            ),
            ("fn x() { (self.f)(c); }", "`)(`"),
            (
                "fn x() { let f = SftpSession::remove_file; }",
                "SftpSession::remove_file",
            ),
            (
                "fn x() { let f = [Channel::data_bytes]; }",
                "Channel::data_bytes",
            ),
            ("fn x() { v.map(SftpSession::new); }", "SftpSession::new"),
            (
                "fn x() { let f = russh_sftp::client::SftpSession::symlink; }",
                "russh_sftp::client::SftpSession::symlink",
            ),
            ("fn x() { let f = client::connect; }", "client::connect"),
        ] {
            let found = wire_with(&format!("{SSH_IMPORTS}{sample}"));
            assert!(
                found.contains(expected) && found.contains("(R2)"),
                "not found: {sample}\n{found}"
            );
        }
    }

    /// Nothing of the SSH crates may leave wire.rs: no `pub` item naming them (accessors,
    /// parameters, fields, aliases), no `pub use`, no module of its own.
    #[test]
    fn exposing_the_ssh_crates_from_wire_rs_is_found() {
        for (sample, expected) in [
            (
                "impl Conn { pub(crate) fn raw(&self) -> &Handle<Client> { &self.handle } }",
                "raw exposes Handle",
            ),
            (
                "pub(crate) fn take(c: Channel<client::Msg>) {}",
                "take exposes Channel",
            ),
            (
                "pub(crate) struct Wrap { pub(crate) inner: SftpSession, size: u64 }",
                "inner exposes SftpSession",
            ),
            (
                "pub(crate) struct Tuple(pub(crate) Channel<client::Msg>);",
                "exposes Channel",
            ),
            (
                "pub(crate) type Raw = Handle<Client>;",
                "Raw exposes Handle",
            ),
            (
                "pub(super) const FLAGS: OpenFlags = OpenFlags::READ;",
                "FLAGS exposes OpenFlags",
            ),
            (
                "pub(crate) fn path() -> russh_sftp::client::fs::File { todo!() }",
                "path exposes russh_sftp",
            ),
            ("pub(crate) use russh::Channel as RawChannel;", "re-exports"),
            ("pub use crate::error::DeviceError;", "re-exports"),
            ("mod helper;", "declares module helper"),
            ("mod inline { fn f() {} }", "declares module inline"),
        ] {
            let found = wire_with(&format!("{SSH_IMPORTS}{sample}"));
            assert!(
                found.contains(expected) && found.contains("(R2)"),
                "not found: {sample}\n{found}"
            );
        }
        // Private items may use the SSH crates freely; pub items that do not name them pass;
        // constants and variants of the SSH crates are not function values.
        let allowed = "pub(crate) struct Conn { handle: Handle<Client> }\nfn helper(c: &Channel<client::Msg>) -> Option<SftpSession> { None }\npub(crate) async fn open(&self, path: &str) -> Result<Option<u8>, DeviceError> { self.inner.open_with_flags(path, OpenFlags::READ).await }\npub(crate) struct Stat { pub(crate) size: u64, pub(crate) mode: u32 }\nfn k() -> bool { matches!(x, client::Msg::Close) }\n#[cfg(test)]\nmod tests { use super::*; }\n";
        assert_eq!(
            wire_with(&format!("{SSH_IMPORTS}{allowed}")),
            "",
            "allowed constructs"
        );
    }

    /// The check's four ways to hand an SSH value out without a `pub` item naming the crates
    /// (Important 15), and a `pub` signature naming a foreign type that is not from the SSH
    /// crates: each is a finding.
    #[test]
    fn handing_ssh_values_out_through_aliases_impls_or_foreign_types_is_found() {
        for (sample, expected) in [
            (
                "type Session = Handle<Client>;\nimpl Conn { pub(crate) fn session(&self) -> &Session { &self.handle } }",
                "session names Session",
            ),
            (
                "impl std::ops::Deref for Conn { type Target = Handle<Client>; fn deref(&self) -> &Handle<Client> { &self.handle } }",
                "implements Deref",
            ),
            (
                "impl AsRef<Channel<client::Msg>> for Exec { fn as_ref(&self) -> &Channel<client::Msg> { &self.channel } }",
                "implements AsRef",
            ),
            (
                "impl From<Conn> for Handle<Client> { fn from(c: Conn) -> Self { c.handle } }",
                "implements From",
            ),
            (
                "impl Conn { pub(crate) fn started(&self) -> std::time::Instant { self.at } }",
                "started names Instant",
            ),
        ] {
            let found = wire_with(&format!("{SSH_IMPORTS}{sample}"));
            assert!(
                found.contains(expected) && found.contains("(R2)"),
                "not found: {sample}\n{found}"
            );
        }
    }

    /// A `pub` enum's variants are as public as the enum: their payload types (tuple and struct
    /// variants) must pass the type allow-list too (Minor 16), even when the enum reuses an
    /// allowed name.
    #[test]
    fn pub_enum_variant_payloads_are_checked() {
        for (sample, expected) in [
            (
                "pub(crate) enum Stat { Raw(Channel<client::Msg>) }",
                "Stat::Raw names Channel",
            ),
            (
                "pub enum Exec { Open { channel: Handle<Client>, size: u64 } }",
                "Exec::Open names Handle",
            ),
            (
                "pub(super) enum Conn { A(u8), B(std::time::Instant) }",
                "Conn::B names Instant",
            ),
        ] {
            let found = wire_with(&format!("{SSH_IMPORTS}{sample}"));
            assert!(
                found.contains(expected) && found.contains("(R2)"),
                "not found: {sample}\n{found}"
            );
        }
        // Allowed payloads, unit variants, discriminants and variant attributes pass; a private
        // enum is not checked.
        let allowed = "pub(crate) enum Stat { Unit, Tuple(u8, Option<String>), Named { size: u64 }, Fixed = 3, #[allow(dead_code)] Marked(bool) }\nenum Private { Raw(Channel<client::Msg>) }\nstruct Wrapper(u8);\n";
        assert_eq!(
            wire_with(&format!("{SSH_IMPORTS}{allowed}")),
            "",
            "allowed constructs; variant and tuple-struct definitions are not calls"
        );
        // Constructing a variant is still a call the allow-list checks.
        assert!(
            wire_with(&format!(
                "{SSH_IMPORTS}enum Private {{ Raw(u8) }}\nfn f() {{ let _ = Private::Raw(1); }}"
            ))
            .contains("calls Raw")
        );
    }

    /// No conversion, borrow, deref, iteration or indexing impl in wire.rs, and every other
    /// trait impl's associated types and method signatures use only allowed types; an alias of
    /// an SSH type counts as that type.
    #[test]
    fn conversion_impls_and_other_trait_impls_are_checked() {
        for name in [
            "Deref",
            "DerefMut",
            "AsRef<u8>",
            "AsMut<u8>",
            "Borrow<u8>",
            "BorrowMut<u8>",
            "From<u8>",
            "Into<u8>",
            "TryFrom<u8>",
            "TryInto<u8>",
            "IntoIterator",
            "Index<usize>",
            "IndexMut<usize>",
        ] {
            let trait_name = name.split('<').next().unwrap();
            let found = wire_with(&format!("impl {name} for Stat {{}}"));
            assert!(
                found.contains(&format!("implements {trait_name}")),
                "not found: impl {name}\n{found}"
            );
        }
        for (sample, expected) in [
            (
                "impl Iterator for Exec { type Item = Channel<client::Msg>; fn next(&mut self) -> Option<Self::Item> { None } }",
                "Item names Channel",
            ),
            (
                "impl std::future::Future for Exec { type Output = Handle<Client>; }",
                "Output names Handle",
            ),
            (
                "type Raw = Handle<Client>;\nimpl Probe for Raw {}",
                "names the SSH crates' Raw",
            ),
            (
                "type Raw = Handle<Client>;\npub(crate) fn raw(c: &Conn) -> Option<Raw> { None }",
                "raw exposes Raw",
            ),
        ] {
            let found = wire_with(&format!("{SSH_IMPORTS}{sample}"));
            assert!(
                found.contains(expected) && found.contains("(R2)"),
                "not found: {sample}\n{found}"
            );
        }
        // The SSH client handler wire.rs needs, and pub items using only allowed types, pass.
        let allowed = "use russh::keys::PublicKeyOrCertificate;\nstruct Client;\nimpl client::Handler for Client { type Error = russh::Error; async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> { Ok(true) } }\npub(super) const LIMIT: Duration = Duration::from_secs(1);\npub(crate) async fn read(&mut self, buf: &mut [u8]) -> Result<usize, DeviceError> { Ok(0) }\npub(crate) fn exit(&self) -> Option<u32> { None }\npub(crate) struct Stat { pub(crate) size: u64, pub(crate) regular: bool }\npub(crate) async fn peek(host: &str, port: u16, known: Option<&str>) -> Result<String, DeviceError> { Ok(String::new()) }\n";
        assert_eq!(
            wire_with(&format!("{SSH_IMPORTS}{allowed}")),
            "",
            "allowed constructs"
        );
    }

    /// R1 keeps the SSH crates' names out of every pl-device file other than wire.rs, the
    /// build script and a would-be submodule of wire.rs included.
    #[test]
    fn the_ssh_crates_are_named_nowhere_else_in_pl_device() {
        for (path, text) in [
            (
                "crates/pl-device/src/ssh.rs",
                "fn f(c: &russh::Channel<russh::client::Msg>) {}\n",
            ),
            (
                "crates/pl-device/src/backup.rs",
                "use russh_sftp::client::SftpSession;\n",
            ),
            (
                "crates/pl-device/src/ssh/info.rs",
                "fn f() -> r#russh::Error { todo!() }\n",
            ),
            (
                "crates/pl-device/src/ssh/wire/helper.rs",
                "use russh::Channel;\n",
            ),
            (
                "crates/pl-device/src/backup/manifest.rs",
                "type T = russh::client::Handle<()>;\n",
            ),
            (
                "crates/pl-device/build.rs",
                "fn main() { let _ = russh::Error::Disconnect; }\n",
            ),
        ] {
            let found = rules(&findings(repo(&[(path, text)]).path()));
            assert!(
                found.contains(&format!("{path}: only {WIRE} may name the SSH crates (R1)")),
                "not found: {path}\n{found}"
            );
        }
    }

    #[test]
    fn exec_must_take_a_static_str_from_a_template() {
        let dir = repo(&[(
            "crates/pl-device/src/ssh/wire.rs",
            "use russh::client;\nfn exec(command: &str) { channel.exec(true, command); }\n",
        )]);
        assert!(rules(&findings(dir.path())).contains("(R3)"));
        let dir = repo(&[(
            "crates/pl-device/src/ssh.rs",
            "fn run(s: &'static str) { self.conn.exec(s); }\n",
        )]);
        assert!(rules(&findings(dir.path())).contains("(R3)"));
        let dir = repo(&[(
            "crates/pl-device/src/backup.rs",
            "fn x() { self.conn.exec(Template::A.command_line()); }\n",
        )]);
        assert!(
            rules(&findings(dir.path())).contains("(R3)"),
            "a second caller"
        );
        assert!(
            wire_with("fn other(command: String) {}").contains("(R3)"),
            "a second, owned `command:`"
        );
    }

    #[test]
    fn leaks_scans_and_tablet_writes_are_found() {
        let dir = repo(&[(
            "crates/pl-device/src/backup.rs",
            "fn x() { Box::leak(s.into_boxed_str()); }\n",
        )]);
        assert!(rules(&findings(dir.path())).contains("(R4)"));
        let dir = repo(&[(
            "crates/pl-device/src/backup.rs",
            "fn x() { crate::discover::scan(); }\n",
        )]);
        assert!(rules(&findings(dir.path())).contains("(R6)"));
        let dir = repo(&[("crates/pl_bridge/src/device.rs", "struct TabletWrite;\n")]);
        assert!(rules(&findings(dir.path())).contains("(R7)"));
    }

    #[test]
    fn write_capable_command_lines_are_found() {
        for bad in [
            "cat /etc/hosts > /etc/x",
            "rm -rf /home/root",
            "systemctl restart xochitl",
            "sed -i s/a/b/ /etc/hosts",
            "t=$(mktemp) && cat /etc/hosts",
            "find etc -print0 | xargs -0 sha256sum",
        ] {
            let text = format!(
                "// BEGIN COMMAND LINES\nconst A: &str = \"{bad}\";\n// END COMMAND LINES\n"
            );
            let dir = repo(&[("crates/pl-device/src/ssh/templates.rs", &text)]);
            assert!(rules(&findings(dir.path())).contains("(R5)"), "{bad}");
        }
        let dir = repo(&[(
            "crates/pl-device/src/ssh/templates.rs",
            "const A: &str = \"cat /etc/version\";\n",
        )]);
        assert!(
            rules(&findings(dir.path())).contains("(R5)"),
            "missing markers"
        );
        let dir = repo(&[(
            "crates/pl-device/build.rs",
            "// BEGIN COMMAND LINES\nlet a = \"cd / && tar -cf - etc\";\n// END COMMAND LINES\n",
        )]);
        assert!(
            rules(&findings(dir.path())).contains("(R5)"),
            "the build script is scanned too"
        );
    }

    /// Every forbidden program is found as the first word of a command: at the start and after
    /// every separator, in a string literal (with real and escaped newlines) and in raw text.
    #[test]
    fn every_forbidden_program_is_found_after_every_separator() {
        let separators = [
            "",
            "\n",
            ";",
            " ; ",
            "&&",
            " && ",
            "||",
            "|",
            "&",
            "(",
            "$(",
            "`",
            "{ ",
            "; do ",
            "; then ",
            " -exec ",
            " && FOO=1 ",
            "; if ! ",
        ];
        let mut programs: Vec<&str> = SHELL_COMMANDS.to_vec();
        programs.extend([
            "mkfs.ext4",
            "mkfs",
            "fsck.vfat",
            "/bin/rm",
            "/usr/sbin/flash_erase",
        ]);
        for program in programs {
            for separator in separators {
                let line = if separator.is_empty() {
                    format!("{program} /etc/x")
                } else {
                    format!("cat /etc/version{separator}{program} /etc/x")
                };
                assert!(!template_problems(&line).is_empty(), "not found: {line:?}");
                assert!(
                    !shell_problems(&line).is_empty(),
                    "not found in raw text: {line:?}"
                );
            }
        }
    }

    #[test]
    fn hostile_command_lines_are_found() {
        for line in [
            "dd if=/dev/zero of=/dev/mmcblk2boot0",
            "cat /dev/mtd0",
            "cat /etc/x;rm /etc/x",
            "cat /etc/x|sh",
            "cat /etc/x | sh",
            "find /home/root -delete",
            "find /home/root -fprint /home/root/x",
            "find /home/root -exec rm {} +",
            "find /home/root -execdir /bin/mv {} /tmp +",
            "fw_setenv bootcmd x",
            "cat /var/lib/uboot/uboot.env",
            "cat /etc/x > /etc/y",
            "cat /etc/x >> /etc/y",
            "cat /etc/x 2>/etc/y",
            "cat < /etc/x",
            "echo `rm /etc/x`",
            "echo $(rm /etc/x)",
            "for r in etc; do rm \"$r\"; done",
            "s=0 rm /etc/x",
            "(cd / && rm x)",
            "busybox rm /etc/x",
            "env rm /etc/x",
            "nohup reboot",
            "xargs rm",
            "tee /etc/x",
            "truncate -s 0 /etc/x",
            "mkfs.ext4 /dev/mmcblk2p4",
            "flash_erase /dev/mtd0 0 0",
            "nandwrite -p /dev/mtd0 image",
            ". /etc/x",
            "sh -c 'cat /etc/x'",
        ] {
            assert!(!template_problems(line).is_empty(), "not found: {line:?}");
        }
        // An escaped newline inside a Rust literal starts a new command too.
        assert!(!shell_problems("const A: &str = \"cat /etc/version\\nrm /etc/x\";").is_empty());
    }

    /// The real command lines pass: D2's templates and the backup commands D4 adds to
    /// `build.rs` (the phase D plan's text, verbatim).
    #[test]
    fn the_read_and_backup_command_lines_pass() {
        let templates = "/// The device model string (path confirmed on a reMarkable 2, research note R6).\nconst READ_MODEL: &str = \"cat /sys/devices/soc0/machine\";\n/// The software build stamp (path confirmed on a reMarkable 2, research note R6).\nconst READ_VERSION: &str = \"cat /etc/version\";\n/// The software release, the IMG_VERSION= line (path confirmed on a reMarkable 2, research note R6).\nconst READ_OS_RELEASE: &str = \"cat /etc/os-release\";";
        assert_eq!(shell_problems(templates), Vec::<String>::new());
        let backup = "/// BusyBox-safe (research note R6): find -exec sha256sum {} + and du -sk; nothing written.\nconst LOOP_HEAD: &str = \"cd / && s=0 && for r in \";\nconst MANIFEST_TAIL: &str =\n    \"; do if [ -e \\\"$r\\\" ]; then find \\\"$r\\\" -type f -exec sha256sum {} + || s=1; fi; done; exit $s\";\nconst LINKS_TAIL: &str = \"; do if [ -e \\\"$r\\\" ]; then find \\\"$r\\\" -type l || s=1; fi; done; exit $s\";\nconst SIZE_TAIL: &str = \"; do if [ -e \\\"$r\\\" ]; then du -sk \\\"$r\\\" || s=1; fi; done; exit $s\";";
        assert_eq!(shell_problems(backup), Vec::<String>::new());
    }

    /// The re-review's additions (minor 11): BusyBox hardware writers that need no `/dev/` path,
    /// in-place editors and converters, decoders that write with `-o`, `openssl -out`, `udevadm`.
    #[test]
    fn hardware_writers_and_in_place_editors_are_found() {
        for program in [
            "devmem", "i2cset", "vi", "ed", "ex", "dos2unix", "unix2dos", "unlzma", "lzop",
            "uudecode", "openssl", "udevadm",
        ] {
            for line in [
                format!("{program} /etc/x"),
                format!("cat /etc/version; {program} /etc/x"),
            ] {
                assert!(!template_problems(&line).is_empty(), "not found: {line:?}");
            }
        }
    }

    #[test]
    fn a_missing_template_file_fails() {
        let dir = repo(&[]);
        std::fs::rename(
            dir.path().join(TEMPLATES),
            dir.path().join("crates/pl-device/src/ssh/commands.rs"),
        )
        .unwrap();
        assert!(
            rules(&findings(dir.path())).contains("template file is missing"),
            "{:?}",
            findings(dir.path())
        );
    }

    #[test]
    fn string_literals_are_unescaped() {
        assert_eq!(
            string_literals(
                "let a = \"x\\ny\\t\\\"z\\\"\\x41\\u{42}\"; // \"not a literal\"\nlet b = \"c\\\n    d\";"
            ),
            ["x\ny\t\"z\"AB", "cd"]
        );
    }

    /// A build script shaped like `crates/pl-device/build.rs`: all text in the command-line
    /// region; outside it, literals hold only placeholders, spaces and colons.
    const GOOD_BUILD: &str = r#"// BEGIN COMMAND LINES
const HEAD: &str = "cd / && s=0 && for r in ";
const TAIL: &str = "; do if [ -e \"$r\" ]; then du -sk \"$r\" || s=1; fi; done; exit $s";
const DATA: &str = "tablet-backup-set.toml";
const SEP: &str = " ";
// END COMMAND LINES
fn main() -> Result<(), String> {
    // A comment outside the region may say anything: "rm -rf" > x.
    let joined = [DATA].join(SEP);
    let line = format!("{HEAD}{joined}{TAIL}");
    let text = std::fs::read_to_string(DATA).map_err(|e| format!("{DATA}: {e}"))?;
    let shown = format!("{}: {line:?} {text:#?} {0}", DATA);
    let _ = (shown, " ");
    Ok(())
}
"#;

    /// A backup set like the real one.
    const GOOD_SET: &str = "roots = [\"home/root\", \"etc\", \"usr/local\"]\n";

    /// The device findings for a repository whose build script is `text` (with `GOOD_SET`).
    fn build_findings(text: &str) -> String {
        rules(&findings(
            repo(&[(BUILD, text), (BACKUP_SET, GOOD_SET)]).path(),
        ))
    }

    /// The device findings for a repository with `GOOD_BUILD` and the backup set `set`.
    fn set_findings(set: &str) -> String {
        rules(&findings(
            repo(&[(BUILD, GOOD_BUILD), (BACKUP_SET, set)]).path(),
        ))
    }

    #[test]
    fn a_build_script_with_all_its_text_in_the_region_passes() {
        assert_eq!(build_findings(GOOD_BUILD), "");
    }

    /// The D4 review's three mutations of the build script (Important 1): each fails the gate.
    #[test]
    fn the_reviewed_build_script_mutations_are_found() {
        // 1. A deleting find action inside the region.
        let delete = GOOD_BUILD.replace("du -sk", "find . -delete -o du -sk");
        assert!(
            build_findings(&delete).contains("command line contains \"-delete\" (R5)"),
            "{}",
            build_findings(&delete)
        );
        // 2. A redirection appended to the composition in main, outside the region.
        let redirect = GOOD_BUILD.replace("{HEAD}{joined}{TAIL}\"", "{HEAD}{joined}{TAIL} > x\"");
        assert_ne!(redirect, GOOD_BUILD);
        assert!(
            build_findings(&redirect).contains("outside the command-line region holds text"),
            "{}",
            build_findings(&redirect)
        );
        // 3. The markers renamed (no region any more) and rm in the tail.
        let renamed = GOOD_BUILD
            .replace("// BEGIN COMMAND LINES", "// BEGIN LINES")
            .replace("// END COMMAND LINES", "// END LINES")
            .replace("du -sk", "rm -rf");
        let found = build_findings(&renamed);
        assert!(found.contains("no `// BEGIN COMMAND LINES`"), "{found}");
        assert!(
            found.contains("outside the command-line region holds text"),
            "{found}"
        );
    }

    /// An existing build script must have its region; only a missing build script is optional.
    #[test]
    fn a_build_script_without_its_region_fails() {
        let found = build_findings("fn main() {}\n");
        assert!(
            found.contains("build.rs: no `// BEGIN COMMAND LINES`"),
            "{found}"
        );
        assert!(!rules(&findings(repo(&[]).path())).contains("build.rs"));
    }

    #[test]
    fn literals_outside_the_region_may_hold_only_placeholders_spaces_and_colons() {
        for good in [
            "",
            " ",
            "{}",
            "{e}",
            "{0}{1}",
            "{DATA}: {e}",
            "{root:?} {b:#?}",
            "{HEAD}{joined}{TAIL}",
            "{_x:}",
        ] {
            assert!(placeholder_only(good), "{good:?}");
        }
        for bad in [
            "x", "{a} b", "{{", "}}", "{a:>8}", "{a", "a}", "{a.b}", "{-}", "{a}>{b}", "{a};{b}",
            "{a}|{b}", "{a}\n{b}", "{a}\t{b}", "{a}&{b}",
        ] {
            assert!(!placeholder_only(bad), "{bad:?}");
        }
        // Escapes are read: "\x3e" is a `>`.
        let escaped = GOOD_BUILD.replace("{HEAD}{joined}{TAIL}\"", "{HEAD}{joined}{TAIL}\\x3ex\"");
        assert!(build_findings(&escaped).contains("holds text"));
        // Byte strings and raw strings are literals too.
        for literal in ["b\"etc > x\"", "r\"> x\"", "r#\"> x\"#"] {
            let text = GOOD_BUILD.replace(
                "let _ = (shown, \" \");",
                &format!("let _ = ({literal}, shown);"),
            );
            assert!(build_findings(&text).contains("holds text"), "{literal}");
        }
    }

    /// The D4 re-review's route (Important 1): a module of the build script lives in a file the
    /// gate never reads, so its text would reach a command line through a placeholder-only
    /// format. Inline modules and `#[path]` are found too.
    #[test]
    fn modules_of_the_build_script_are_found() {
        let text = GOOD_BUILD
            .replace("fn main()", "mod d4rr_extra;\nfn main()")
            .replace(
                "{HEAD}{joined}{TAIL}\"",
                "{HEAD}{joined}{TAIL}{}\", d4rr_extra::T",
            );
        assert_ne!(text, GOOD_BUILD);
        let dir = repo(&[
            (BUILD, &text),
            (
                "crates/pl-device/d4rr_extra.rs",
                "pub const T: &str = \" > x\";\n",
            ),
        ]);
        let found = rules(&findings(dir.path()));
        assert!(found.contains("declares a module"), "{found}");
        for shape in [
            "mod inline {\n    pub const T: &str = \"\";\n}",
            "#[path = \"x.rs\"]\nmod other;",
        ] {
            let found =
                build_findings(&GOOD_BUILD.replace("fn main()", &format!("{shape}\nfn main()")));
            assert!(found.contains("declares a module"), "{shape}: {found}");
        }
        let found =
            build_findings(&GOOD_BUILD.replace("fn main()", "#[path = \"x.rs\"]\nfn main()"));
        assert!(found.contains("#[path]"), "{found}");
    }

    #[test]
    fn byte_and_c_strings_in_the_build_script_are_found() {
        for literal in ["b\"{a}\"", "br\"{a}\"", "c\"{a}\""] {
            let text = GOOD_BUILD.replace(
                "let _ = (shown, \" \");",
                &format!("let _ = ({literal}, shown);"),
            );
            let found = build_findings(&text);
            assert!(found.contains("byte or C string"), "{literal}: {found}");
        }
    }

    /// A char literal other than the path characters `/ . _ -` is found: a `'>'` handed to a
    /// placeholder-only format would add a redirection (the re-review's M5).
    #[test]
    fn char_literals_outside_the_path_characters_are_found() {
        let text = GOOD_BUILD.replace("{HEAD}{joined}{TAIL}\"", "{HEAD}{joined}{TAIL}{}\", '>'");
        let found = build_findings(&text);
        assert!(found.contains("char literal '>'"), "{found}");
        for bad in ["'>'", "b'>'", "'|'", "' '", "'\\n'", "'\\x3e'"] {
            let text = GOOD_BUILD.replace(
                "let _ = (shown, \" \");",
                &format!("let _ = ({bad}, shown);"),
            );
            assert!(build_findings(&text).contains("char literal"), "{bad}");
        }
        for good in ["'/'", "'.'", "'_'", "'-'", "b'/'", "b'.'", "b'_'", "b'-'"] {
            let text = GOOD_BUILD.replace(
                "let _ = (shown, \" \");",
                &format!("let _ = ({good}, shown);"),
            );
            assert_eq!(build_findings(&text), "", "{good}");
        }
    }

    /// The build script reads only the data file and OUT_DIR: text from another file, the
    /// environment, the arguments, stdin or another program would reach a command line unscanned.
    #[test]
    fn inputs_other_than_the_data_file_and_out_dir_are_found() {
        for call in [
            "std::fs::read_to_string(OTHER)",
            "std::fs::read(DATA)",
            "std::fs::File::open(DATA)",
            "std::fs::OpenOptions::new()",
            "std::fs::read_dir(DATA)",
            "std::fs::read_link(DATA)",
            "std::env::var(DATA)",
            "std::env::var_os(DATA)",
            "std::env::vars()",
            "std::env::args()",
            "std::io::stdin()",
            "std::process::Command::new(DATA)",
        ] {
            let text = GOOD_BUILD.replace(
                "let _ = (shown, \" \");",
                &format!("let _ = ({call}, shown);"),
            );
            assert!(build_findings(&text).contains("reads input"), "{call}");
        }
        let out_dir = GOOD_BUILD.replace(
            "let _ = (shown, \" \");",
            "let _ = (std::env::var(OUT_DIR), shown);",
        );
        assert_eq!(build_findings(&out_dir), "");
    }

    /// The gate checks the backup set's roots itself (the D4 re-review 2's Minor 1): a root
    /// holding `>` fails, whatever the build script would accept.
    #[test]
    fn a_root_holding_shell_text_fails_the_gate() {
        let found = set_findings("roots = [\"etc\", \"usr/local>x\"]\n");
        assert!(
            found.contains("tablet-backup-set.toml: root \"usr/local>x\""),
            "{found}"
        );
        assert!(found.contains("(R5)"), "{found}");
    }

    /// The re-review's M7: the real build script with its character check relaxed accepts a
    /// root holding `>`; the gate refuses the root from the data file all the same.
    #[test]
    fn a_relaxed_build_script_and_a_shell_root_fail_the_gate() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let real = std::fs::read_to_string(root.join(BUILD)).unwrap();
        let strict = "b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/')";
        assert!(
            real.contains(strict),
            "the build script's character check moved"
        );
        let relaxed = real.replace(strict, "b.is_ascii_graphic()");
        let set = "roots = [\"home/root\", \"etc\", \"usr/local>x\"]\n";
        let found = rules(&findings(
            repo(&[(BUILD, &relaxed), (BACKUP_SET, set)]).path(),
        ));
        assert!(
            found.contains("root \"usr/local>x\" is not a plain relative path"),
            "{found}"
        );
        assert_eq!(
            rules(&findings(
                repo(&[(BUILD, &relaxed), (BACKUP_SET, GOOD_SET)]).path()
            )),
            "",
            "the relaxed script alone passes: the gate reads no build-script logic"
        );
    }

    #[test]
    fn every_root_the_build_script_refuses_fails_the_gate() {
        for (set, why) in [
            ("roots = [\"../etc\"]", "not a plain relative path"),
            ("roots = [\"/etc\"]", "not a plain relative path"),
            ("roots = [\"-rf\"]", "not a plain relative path"),
            ("roots = [\".\"]", "not a plain relative path"),
            ("roots = [\"etc/...\"]", "not a plain relative path"),
            ("roots = [\"etc//x\"]", "not a plain relative path"),
            ("roots = [\"etc; rm\"]", "not a plain relative path"),
            ("roots = [\"etc $(x)\"]", "not a plain relative path"),
            ("roots = [\"\"]", "not a plain relative path"),
            ("roots = [\"var\"]", "boot partition"),
            ("roots = [\"var/lib/uboot\"]", "boot partition"),
            ("roots = [\"var/log\"]", "boot partition"),
            ("roots = [\"boot/efi\"]", "boot partition"),
            ("roots = [\"proc\"]", "kernel or device filesystem"),
            ("roots = [\"sys/kernel\"]", "kernel or device filesystem"),
            ("roots = [\"dev\"]", "kernel or device filesystem"),
            ("roots = [\"etc/uboot\"]", "contains \"uboot\""),
            ("roots = [\"usr/dev/x\"]", "contains \"/dev/\""),
            ("roots = [\"etc\", \"etc/hosts\"]", "overlap"),
            ("roots = [\"etc\", \"etc\"]", "overlap"),
            ("roots = []", "no root"),
            ("roots = [\"etc\", 1]", "not a string"),
            ("other = 1", "only the key roots"),
            ("roots = \"etc\"", "array of strings"),
            ("roots = [", "not TOML"),
        ] {
            let found = set_findings(&format!("{set}\n"));
            assert!(
                found.contains(why) && found.contains("(R5)"),
                "{set}: {found}"
            );
        }
        // The spec's strict list (option a) passes, so switching to it needs no gate change.
        let strict = "roots = [\"home/root/.local/share/remarkable/xochitl\", \"home/root/.config/remarkable\", \"home/root/rmfakecloud\", \"usr/local/share/ca-certificates\", \"etc/ssl/certs\", \"etc/systemd/system\", \"etc/hosts\"]\n";
        assert_eq!(set_findings(strict), "");
    }

    /// A build script without its data file fails: the roots would go unchecked.
    #[test]
    fn a_build_script_without_its_backup_set_fails() {
        let found = rules(&findings(repo(&[(BUILD, GOOD_BUILD)]).path()));
        assert!(
            found.contains("tablet-backup-set.toml: the backup set is missing"),
            "{found}"
        );
    }

    /// Macros that make text from tokens, files or the environment would bypass the literal
    /// check, so the build script may not use them.
    #[test]
    fn text_making_macros_in_the_build_script_are_found() {
        for call in [
            "stringify!(rm)",
            "concat!(1, 2)",
            "include_str!(DATA)",
            "include_bytes!(DATA)",
            "include!(DATA)",
            "env!(DATA)",
            "option_env!(DATA)",
        ] {
            let text = GOOD_BUILD.replace("Ok(())", &format!("let _ = {call};\n    Ok(())"));
            let found = build_findings(&text);
            assert!(found.contains("makes text with a macro"), "{call}: {found}");
        }
    }
}
