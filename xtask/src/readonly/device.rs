// SPDX-License-Identifier: AGPL-3.0-or-later
//! Device rules of `cargo xtask readonly-gate`: in M1 nothing can write to the tablet.
//! R1 reads tokens, so comments and string literals never trip it (the bridge's log filter names
//! the SSH crates' targets as strings, CA12). The other rules are textual on purpose: they are
//! meant to be obvious, and a false positive is fixed by rewording a comment.

use std::path::{Path, PathBuf};

const WIRE: &str = "crates/pl-device/src/ssh/wire.rs";
const TEMPLATES: &str = "crates/pl-device/src/ssh/templates.rs";
const BUILD: &str = "crates/pl-device/build.rs";
const DEVICE_SRC: &str = "crates/pl-device/src";
/// Test-only crates: they hold the fixture server, which needs the SSH crates.
const TEST_CRATES: [&str; 2] = ["pl-testkit", "pl-bench"];

/// R2: SFTP and channel calls that could change the tablet.
const WIRE_FORBIDDEN: [&str; 24] = [
    "OpenFlags::WRITE",
    "OpenFlags::CREATE",
    "OpenFlags::APPEND",
    "OpenFlags::TRUNCATE",
    "OpenFlags::EXCLUDE",
    ".create(",
    ".create_dir(",
    ".remove_file(",
    ".remove_dir(",
    ".rename(",
    ".symlink(",
    ".set_metadata(",
    ".write(",
    ".write_all(",
    ".data(",
    ".request_shell(",
    ".request_pty(",
    ".set_env(",
    ".signal(",
    "tcpip",
    "streamlocal",
    "x11",
    "agent",
    "make_writer",
];

/// R5: shell tokens that can write, delete, change state, create a temp file or fetch. (the
/// tablet's root filesystem has little free space: a template may not even create a temp file.)
const SHELL_FORBIDDEN: [&str; 32] = [
    ">",
    "<",
    "`",
    "$(",
    " rm ",
    "rm -",
    " mv ",
    " cp ",
    " dd ",
    "tee",
    "sed",
    "chmod",
    "chown",
    "mkdir",
    "touch",
    " ln ",
    "systemctl",
    "mount",
    "reboot",
    "wget",
    "curl",
    "scp",
    "tar ",
    "kill",
    "passwd",
    "eval",
    "sh -c",
    "truncate",
    "install ",
    "opkg",
    "mktemp",
    "xargs",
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
            // R2
            for token in WIRE_FORBIDDEN {
                if text.contains(token) {
                    findings.push(format!("{rel}: contains {token} (R2)"));
                }
            }
            // R3, wire half
            if !text.contains("command: &'static str") {
                findings.push(format!(
                    "{rel}: exec must take `command: &'static str` (R3)"
                ));
            }
            if text.matches(".exec(").count() != 1 {
                findings.push(format!("{rel}: exactly one .exec( call is allowed (R3)"));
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
        } else {
            for line in text.lines().filter(|line| line.contains(".exec(")) {
                device_exec_lines.push((rel.clone(), line.trim().to_owned()));
            }
        }
    }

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
        let Ok(text) = std::fs::read_to_string(repo_root.join(rel)) else {
            continue;
        };
        let regions = command_regions(&text);
        if regions.is_empty() && required && repo_root.join(WIRE).exists() {
            findings.push(format!("{rel}: no `{BEGIN}` … `{END}` region (R5)"));
        }
        for line in regions {
            for token in SHELL_FORBIDDEN {
                if line.contains(token) {
                    findings.push(format!(
                        "{rel}: command line contains {token:?} (R5): {}",
                        line.trim()
                    ));
                }
            }
        }
    }
    findings
}

/// R1: whether `text` names an SSH crate as an identifier. Comments, doc comments and string
/// literals are not identifiers, so they do not count. A file that does not tokenise counts as
/// naming one (fail closed; A1's token rules report it as an error too).
fn names_ssh_crate(text: &str) -> bool {
    let Ok(tokens) = text.parse::<proc_macro2::TokenStream>() else {
        return true;
    };
    let mut flat = Vec::new();
    super::flatten(tokens, &mut flat);
    flat.iter()
        .any(|token| token == "russh" || token == "russh_sftp")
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

    #[test]
    fn a_clean_tree_passes() {
        assert_eq!(findings(repo(&[]).path()), Vec::<String>::new());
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
}
