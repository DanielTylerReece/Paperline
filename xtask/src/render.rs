// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo xtask render-demo | golden | calib-scrub`: thin launchers for pl-render's examples and
//! golden tests, so xtask itself never links MuPDF. Task C11a.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// A parsed render command.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    /// Write PNG, PDF and SVG of every synthetic fixture.
    RenderDemo { out: Option<PathBuf> },
    /// Run the render goldens; `approve` rewrites them.
    Golden { approve: bool },
    /// Scrub calibration goldens in a directory before commit.
    CalibScrub { dir: PathBuf },
}

/// The usage line of the three commands, printed with every argument error.
const USAGE: &str = "usage: cargo xtask render-demo [dir] | golden [--approve] | calib-scrub <dir>";

/// C11b's scrubber, relative to the workspace root; `calib-scrub` answers exit 2 without it.
const CALIB_SCRUB_EXAMPLE: &str = "crates/pl-render/examples/calib_scrub.rs";

/// Parses the arguments after the command word's position (`args[0]` is the command).
pub fn parse(args: &[String]) -> Result<Command, String> {
    // No command takes an option other than `golden --approve`: a word starting with `-` is a
    // mistyped option, never a directory.
    let path = |p: &String| {
        if p.starts_with('-') {
            Err(format!("unknown option `{p}`\n{USAGE}"))
        } else {
            Ok(PathBuf::from(p))
        }
    };
    match args {
        [c] if c == "render-demo" => Ok(Command::RenderDemo { out: None }),
        [c, out] if c == "render-demo" => Ok(Command::RenderDemo {
            out: Some(path(out)?),
        }),
        [c] if c == "golden" => Ok(Command::Golden { approve: false }),
        [c, flag] if c == "golden" && flag == "--approve" => Ok(Command::Golden { approve: true }),
        [c, dir] if c == "calib-scrub" => Ok(Command::CalibScrub { dir: path(dir)? }),
        [c, ..] if c == "calib-scrub" => Err(format!("calib-scrub needs one directory\n{USAGE}")),
        [c, ..] => Err(format!("{c}: bad arguments\n{USAGE}")),
        [] => Err(USAGE.to_owned()),
    }
}

/// The error `run` stops with when `render-demo` has no directory and `CARGO_TARGET_DIR`
/// (`target_dir`) is set but not valid Unicode: [`cargo_line`] passes arguments as `String`s
/// (the plan's signature), a lossy copy would name another directory, and falling back to
/// `target/render-demo` would write build output into the repository, which the maintainer's
/// machines keep out of it. `None` in every other case.
fn default_dir_error(cmd: &Command, target_dir: Option<&OsStr>) -> Option<String> {
    match (cmd, target_dir) {
        (Command::RenderDemo { out: None }, Some(dir))
            if !dir.is_empty() && dir.to_str().is_none() =>
        {
            Some(format!(
                "render-demo: CARGO_TARGET_DIR ({}) is not valid Unicode; give the output \
                 directory: cargo xtask render-demo <dir>\n",
                Path::new(dir).display()
            ))
        }
        _ => None,
    }
}

/// The error `run` stops with when the command's directory, made absolute, is not valid Unicode:
/// [`cargo_line`] passes it as a `String`, and a lossy copy would name another directory. The
/// arguments themselves are Unicode (`main` reads them with `std::env::args`, which panics on
/// other argv), so in practice this catches a relative directory under a non-Unicode `cwd`.
fn non_unicode_dir(cmd: &Command) -> Option<String> {
    let (name, dir) = match cmd {
        Command::RenderDemo { out: Some(dir) } => ("render-demo", dir),
        Command::CalibScrub { dir } => ("calib-scrub", dir),
        _ => return None,
    };
    dir.to_str().is_none().then(|| {
        format!(
            "{name}: the directory {} is not valid Unicode; give one that is\n",
            dir.display()
        )
    })
}

/// The default `render-demo` directory: `$CARGO_TARGET_DIR/render-demo` when the variable is
/// set (and Unicode), else `target/render-demo`, which `run` resolves against the workspace root
/// (`run` refuses with [`default_dir_error`] when the variable is set but not Unicode).
fn default_demo_dir() -> String {
    match std::env::var("CARGO_TARGET_DIR") {
        Ok(dir) if !dir.is_empty() => Path::new(&dir).join("render-demo").display().to_string(),
        _ => "target/render-demo".to_owned(),
    }
}

/// The cargo arguments and extra environment for a command.
pub fn cargo_line(cmd: &Command) -> (Vec<String>, Vec<(String, String)>) {
    let owned = |v: &[&str]| v.iter().map(|a| (*a).to_owned()).collect::<Vec<String>>();
    match cmd {
        Command::Golden { approve } => (
            owned(&[
                "nextest",
                "run",
                "--locked",
                "-p",
                "pl-render",
                "--test",
                "golden",
            ]),
            if *approve {
                vec![("PL_GOLDEN_APPROVE".to_owned(), "1".to_owned())]
            } else {
                Vec::new()
            },
        ),
        Command::RenderDemo { out } => {
            let mut args = owned(&[
                "run",
                "--locked",
                "--release",
                "-p",
                "pl-render",
                "--example",
                "render_demo",
                "--",
            ]);
            args.push(
                out.as_ref()
                    .map_or_else(default_demo_dir, |p| p.display().to_string()),
            );
            (args, Vec::new())
        }
        Command::CalibScrub { dir } => {
            let mut args = owned(&[
                "run",
                "--locked",
                "-p",
                "pl-render",
                "--example",
                "calib_scrub",
                "--",
            ]);
            args.push(dir.display().to_string());
            (args, Vec::new())
        }
    }
}

/// The command with its directory argument made absolute against `cwd`, the directory the user
/// typed it in (cargo runs from the workspace root).
fn resolve(cmd: Command, cwd: &Path) -> Command {
    match cmd {
        Command::RenderDemo { out } => Command::RenderDemo {
            out: out.map(|p| cwd.join(p)),
        },
        Command::CalibScrub { dir } => Command::CalibScrub { dir: cwd.join(dir) },
        golden @ Command::Golden { .. } => golden,
    }
}

/// Runs it from the workspace containing `cwd`; returns the child's exit code (2 when cargo cannot
/// start, or for `calib-scrub` before Task C11b has added its example).
///
/// cargo runs from the workspace root, so a relative directory argument is first made absolute
/// against `cwd` (where the user typed it). Without `--approve` the golden check also clears
/// `PL_GOLDEN_APPROVE` from the child's environment, so a variable left in the shell cannot turn
/// a check into an approval.
pub fn run(args: &[String], cwd: &Path) -> (u8, String, String) {
    let name = args.first().map_or("render", String::as_str);
    let cmd = match parse(args) {
        Ok(cmd) => cmd,
        Err(e) => return (2, String::new(), format!("{e}\n")),
    };
    let root = match crate::workspace::workspace_root(cwd) {
        Ok(root) => root,
        Err(e) => return (2, String::new(), format!("{name}: {e}\n")),
    };
    if matches!(cmd, Command::CalibScrub { .. }) && !root.join(CALIB_SCRUB_EXAMPLE).is_file() {
        return (
            2,
            String::new(),
            "calib-scrub: arrives with Task C11b\n".to_owned(),
        );
    }
    let cmd = resolve(cmd, cwd);
    if let Some(e) = non_unicode_dir(&cmd) {
        return (2, String::new(), e);
    }
    if let Some(e) = default_dir_error(&cmd, std::env::var_os("CARGO_TARGET_DIR").as_deref()) {
        return (2, String::new(), e);
    }
    let (line, env) = cargo_line(&cmd);
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut child = std::process::Command::new(cargo);
    child.args(&line).envs(env).current_dir(&root);
    if cmd == (Command::Golden { approve: false }) {
        child.env_remove("PL_GOLDEN_APPROVE");
    }
    match child.status() {
        Ok(status) => match status.code() {
            Some(code) => (
                u8::try_from(code).unwrap_or(1),
                String::new(),
                String::new(),
            ),
            None => (
                1,
                String::new(),
                format!("{name}: cargo was ended by a signal ({status})\n"),
            ),
        },
        Err(e) => (
            2,
            String::new(),
            format!("{name}: cannot start cargo: {e}\n"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn parses_each_command_and_rejects_bad_arguments() {
        assert_eq!(
            parse(&s(&["render-demo"])),
            Ok(Command::RenderDemo { out: None })
        );
        assert_eq!(
            parse(&s(&["render-demo", "/tmp/x"])),
            Ok(Command::RenderDemo {
                out: Some(PathBuf::from("/tmp/x"))
            })
        );
        assert_eq!(
            parse(&s(&["golden"])),
            Ok(Command::Golden { approve: false })
        );
        assert_eq!(
            parse(&s(&["golden", "--approve"])),
            Ok(Command::Golden { approve: true })
        );
        assert!(parse(&s(&["golden", "--force"])).is_err());
        assert!(parse(&s(&["calib-scrub"])).is_err(), "needs a directory");
        assert_eq!(
            parse(&s(&["calib-scrub", "calib"])),
            Ok(Command::CalibScrub {
                dir: PathBuf::from("calib")
            })
        );
        assert!(parse(&s(&["render-demo", "a", "b"])).is_err());
    }

    #[test]
    fn cargo_lines_run_the_examples_and_tests() {
        let (args, env) = cargo_line(&Command::Golden { approve: true });
        assert_eq!(
            args,
            s(&[
                "nextest",
                "run",
                "--locked",
                "-p",
                "pl-render",
                "--test",
                "golden"
            ])
        );
        assert_eq!(env, vec![("PL_GOLDEN_APPROVE".to_owned(), "1".to_owned())]);
        let (args, env) = cargo_line(&Command::RenderDemo {
            out: Some(PathBuf::from("out")),
        });
        assert_eq!(
            args,
            s(&[
                "run",
                "--locked",
                "--release",
                "-p",
                "pl-render",
                "--example",
                "render_demo",
                "--",
                "out"
            ])
        );
        assert!(env.is_empty());
        // No directory given: the default is always passed explicitly.
        let (args, _) = cargo_line(&Command::RenderDemo { out: None });
        let default = match std::env::var("CARGO_TARGET_DIR") {
            Ok(dir) if !dir.is_empty() => format!("{}/render-demo", dir.trim_end_matches('/')),
            _ => "target/render-demo".to_owned(),
        };
        assert_eq!(args.last(), Some(&default));
        let (args, env) = cargo_line(&Command::Golden { approve: false });
        assert_eq!(args.last().map(String::as_str), Some("golden"));
        assert!(env.is_empty());
        let (args, _) = cargo_line(&Command::CalibScrub {
            dir: PathBuf::from("d"),
        });
        assert_eq!(
            args,
            s(&[
                "run",
                "--locked",
                "-p",
                "pl-render",
                "--example",
                "calib_scrub",
                "--",
                "d"
            ])
        );
    }

    #[test]
    fn options_are_not_directories_and_bad_arguments_exit_2_before_cargo() {
        assert!(parse(&s(&["render-demo", "--out"])).is_err());
        assert!(parse(&s(&["calib-scrub", "-d"])).is_err());
        assert!(parse(&s(&["calib-scrub", "a", "b"])).is_err());
        assert!(parse(&s(&["golden", "--approve", "x"])).is_err());
        assert!(parse(&[]).is_err());
        // A directory that does not exist proves no cargo (not even locate-project) ran.
        let nowhere = Path::new("/nonexistent-c11a-xtask-test");
        let (code, out, err) = run(&s(&["golden", "--force"]), nowhere);
        assert_eq!((code, out.as_str()), (2, ""));
        assert_eq!(err, format!("golden: bad arguments\n{USAGE}\n"));
    }

    #[test]
    fn relative_directories_resolve_against_the_callers_directory() {
        let cwd = Path::new("/work/sub");
        assert_eq!(
            resolve(
                Command::RenderDemo {
                    out: Some(PathBuf::from("demo"))
                },
                cwd
            ),
            Command::RenderDemo {
                out: Some(PathBuf::from("/work/sub/demo"))
            }
        );
        assert_eq!(
            resolve(
                Command::RenderDemo {
                    out: Some(PathBuf::from("/abs"))
                },
                cwd
            ),
            Command::RenderDemo {
                out: Some(PathBuf::from("/abs"))
            }
        );
        assert_eq!(
            resolve(Command::RenderDemo { out: None }, cwd),
            Command::RenderDemo { out: None }
        );
        assert_eq!(
            resolve(
                Command::CalibScrub {
                    dir: PathBuf::from("c")
                },
                cwd
            ),
            Command::CalibScrub {
                dir: PathBuf::from("/work/sub/c")
            }
        );
        assert_eq!(
            resolve(Command::Golden { approve: true }, cwd),
            Command::Golden { approve: true }
        );
    }

    #[test]
    fn a_non_unicode_target_dir_or_directory_is_refused() {
        use std::os::unix::ffi::OsStrExt;
        let bad = OsStr::from_bytes(b"/tmp/c11a-\xff");
        let error = default_dir_error(&Command::RenderDemo { out: None }, Some(bad)).unwrap();
        assert!(
            error.starts_with("render-demo: CARGO_TARGET_DIR (")
                && error.ends_with("is not valid Unicode; give the output directory: cargo xtask render-demo <dir>\n"),
            "{error}"
        );
        let unicode = OsStr::new("/tmp/c11a-ok");
        assert_eq!(
            default_dir_error(&Command::RenderDemo { out: None }, Some(unicode)),
            None
        );
        assert_eq!(
            default_dir_error(&Command::RenderDemo { out: None }, None),
            None
        );
        assert_eq!(
            default_dir_error(&Command::RenderDemo { out: None }, Some(OsStr::new(""))),
            None
        );
        let given = Command::RenderDemo {
            out: Some(PathBuf::from("demo")),
        };
        assert_eq!(
            default_dir_error(&given, Some(bad)),
            None,
            "a directory was given"
        );
        assert_eq!(non_unicode_dir(&given), None);
        let lossy = Command::RenderDemo {
            out: Some(PathBuf::from(bad)),
        };
        assert!(
            non_unicode_dir(&lossy)
                .unwrap()
                .starts_with("render-demo: the directory ")
        );
        let scrub = Command::CalibScrub {
            dir: PathBuf::from(bad),
        };
        assert!(
            non_unicode_dir(&scrub)
                .unwrap()
                .starts_with("calib-scrub: the directory ")
        );
        assert_eq!(non_unicode_dir(&Command::Golden { approve: true }), None);
    }

    #[test]
    fn calib_scrub_before_c11b_answers_exit_2_without_starting_cargo() {
        // A workspace without crates/pl-render/examples/calib_scrub.rs.
        let ws = tempfile::tempdir().unwrap();
        std::fs::write(ws.path().join("Cargo.toml"), "[workspace]\nmembers = []\n").unwrap();
        assert_eq!(
            run(&s(&["calib-scrub", "d"]), ws.path()),
            (
                2,
                String::new(),
                "calib-scrub: arrives with Task C11b\n".to_owned()
            )
        );
    }

    #[test]
    fn this_workspace_has_the_calib_scrub_example() {
        // Task C11b added the scrubber, so `calib-scrub` in this workspace starts it.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        assert!(root.join(CALIB_SCRUB_EXAMPLE).is_file());
    }
}
