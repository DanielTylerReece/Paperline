// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo xtask gen-library [--shape reference|small] [--force] [<dir>]` (Task F2b; reserved by A1, index CA26): a
//! launcher in C11a's style (`render.rs`) for pl-testkit's `gen_library` example, which builds the synthetic
//! library and seeds it into a persistent rmfakecloud data directory, so xtask itself never links MuPDF or starts a
//! container. The default directory is `$HOME/.cache/paperline/reflib/<shape>`, outside the repository; a relative
//! directory is made absolute against the directory the command was typed in, because cargo runs from the workspace
//! root. Output is inherited and the command exits with cargo's code; 2 on bad arguments, without a HOME that is set
//! and valid Unicode when the default directory is needed, or when cargo cannot start.

use std::env::VarError;
use std::path::{Path, PathBuf};

/// The usage line, printed with every argument error.
const USAGE: &str = "usage: cargo xtask gen-library [--shape reference|small] [--force] [dir]";

/// A parsed `gen-library` command.
#[derive(Debug, PartialEq, Eq)]
struct Gen {
    /// `reference` or `small`.
    shape: &'static str,
    /// Rebuild a directory that already holds a library.
    force: bool,
    /// The library directory.
    dir: PathBuf,
}

/// Parses the arguments after the command word; `home` resolves the default directory.
fn parse(args: &[String], home: Option<&str>) -> Result<Gen, String> {
    let mut shape = None;
    let mut force = false;
    let mut dir = None;
    let mut words = args.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "--shape" if shape.is_some() => {
                return Err(format!("gen-library: --shape given twice\n{USAGE}"));
            }
            "--shape" => {
                shape = Some(match words.next().map(String::as_str) {
                    Some("reference") => "reference",
                    Some("small") => "small",
                    Some(other) => {
                        return Err(format!(
                            "gen-library: unknown shape `{other}` (reference or small)\n{USAGE}"
                        ));
                    }
                    None => {
                        return Err(format!(
                            "gen-library: --shape needs reference or small\n{USAGE}"
                        ));
                    }
                });
            }
            "--force" => force = true,
            option if option.starts_with('-') => {
                return Err(format!("gen-library: unknown option `{option}`\n{USAGE}"));
            }
            _ if dir.is_some() => {
                return Err(format!("gen-library: one directory at most\n{USAGE}"));
            }
            path => dir = Some(PathBuf::from(path)),
        }
    }
    let shape = shape.unwrap_or("reference");
    let dir = match (dir, home) {
        (Some(dir), _) => dir,
        (None, Some(home)) if !home.is_empty() => Path::new(home)
            .join(".cache")
            .join("paperline")
            .join("reflib")
            .join(shape),
        (None, _) => {
            return Err(
                "gen-library: HOME is not set or not valid Unicode; give the directory".to_owned(),
            );
        }
    };
    Ok(Gen { shape, force, dir })
}

/// The cargo arguments that run the example.
fn cargo_line(g: &Gen) -> Vec<String> {
    let mut line: Vec<String> = [
        "run",
        "--release",
        "--locked",
        "-p",
        "pl-testkit",
        "--example",
        "gen_library",
        "--",
    ]
    .iter()
    .map(|a| (*a).to_owned())
    .collect();
    line.extend([
        g.dir.display().to_string(),
        "--shape".to_owned(),
        g.shape.to_owned(),
    ]);
    if g.force {
        line.push("--force".to_owned());
    }
    line
}

/// The command `args` (after the command word) asks for, with `home` the HOME variable as `std::env::var` reads it.
/// An unset HOME and one that is not valid Unicode are both no HOME, which [`parse`] refuses only when it needs the
/// default directory: a directory given needs no HOME.
fn command(args: &[String], home: Result<String, VarError>) -> Result<Gen, String> {
    parse(args, home.ok().as_deref())
}

/// Runs the command in `args` (its name first): (exit code, stdout, stderr). Seeding needs a container engine
/// (`gen_library` starts the pinned rmfakecloud), so on the build host it runs in CI only (M1-OPEN-DECISIONS #21).
pub fn run(args: &[String]) -> (u8, String, String) {
    let g = match command(args.get(1..).unwrap_or_default(), std::env::var("HOME")) {
        Ok(g) => g,
        Err(e) => return (2, String::new(), format!("{e}\n")),
    };
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(e) => {
            return (
                2,
                String::new(),
                format!("gen-library: current directory: {e}\n"),
            );
        }
    };
    let root = match crate::workspace::workspace_root(&cwd) {
        Ok(root) => root,
        Err(e) => return (2, String::new(), format!("gen-library: {e}\n")),
    };
    let g = Gen {
        dir: cwd.join(&g.dir),
        ..g
    };
    // cargo_line passes the directory as a String: a lossy copy would name another directory.
    if g.dir.to_str().is_none() {
        return (
            2,
            String::new(),
            format!(
                "gen-library: the directory {} is not valid Unicode; give one that is\n",
                g.dir.display()
            ),
        );
    }
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    match std::process::Command::new(cargo)
        .args(cargo_line(&g))
        .current_dir(&root)
        .status()
    {
        Ok(status) => match status.code() {
            Some(code) => (
                u8::try_from(code).unwrap_or(1),
                String::new(),
                String::new(),
            ),
            None => (
                1,
                String::new(),
                format!("gen-library: cargo was ended by a signal ({status})\n"),
            ),
        },
        Err(e) => (
            2,
            String::new(),
            format!("gen-library: cannot start cargo: {e}\n"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn defaults_to_the_reference_shape_in_the_cache() {
        let c = parse(&s(&[]), Some("/h")).unwrap();
        assert_eq!(
            c,
            Gen {
                shape: "reference",
                force: false,
                dir: "/h/.cache/paperline/reflib/reference".into()
            }
        );
    }

    #[test]
    fn takes_a_shape_a_directory_and_force() {
        let c = parse(&s(&["--shape", "small", "--force", "/x/lib"]), Some("/h")).unwrap();
        assert_eq!(
            c,
            Gen {
                shape: "small",
                force: true,
                dir: "/x/lib".into()
            }
        );
    }

    #[test]
    fn refuses_unknown_shapes_and_a_missing_home() {
        assert!(parse(&s(&["--shape", "huge"]), Some("/h")).is_err());
        assert!(parse(&s(&[]), None).is_err());
    }

    #[test]
    fn the_cargo_line_runs_the_example_in_release() {
        let g = Gen {
            shape: "small",
            force: true,
            dir: "/x".into(),
        };
        assert_eq!(
            cargo_line(&g),
            s(&[
                "run",
                "--release",
                "--locked",
                "-p",
                "pl-testkit",
                "--example",
                "gen_library",
                "--",
                "/x",
                "--shape",
                "small",
                "--force"
            ])
        );
    }

    #[test]
    fn refuses_unknown_options_a_second_directory_and_a_bare_shape() {
        for args in [
            &["--bogus"][..],
            &["/a", "/b"],
            &["--shape"],
            &["--shape", "small", "--shape", "reference"],
        ] {
            assert!(parse(&s(args), Some("/h")).is_err(), "{args:?}");
        }
        // A directory given needs no HOME.
        assert_eq!(parse(&s(&["/x"]), None).map(|g| g.dir), Ok("/x".into()));
    }

    #[test]
    fn home_is_needed_only_for_the_default_directory() {
        use std::os::unix::ffi::OsStringExt;
        let not_unicode = || {
            Err(VarError::NotUnicode(std::ffi::OsString::from_vec(vec![
                b'/', 0xFF,
            ])))
        };
        // A directory given: an unset or non-Unicode HOME does not matter.
        for home in [not_unicode(), Err(VarError::NotPresent)] {
            assert_eq!(command(&s(&["/x"]), home).map(|g| g.dir), Ok("/x".into()));
        }
        // The default directory: HOME must be set and valid Unicode.
        for home in [not_unicode(), Err(VarError::NotPresent)] {
            let err = command(&s(&[]), home).unwrap_err();
            assert!(
                err.contains("HOME") && err.contains("give the directory"),
                "{err}"
            );
        }
        assert_eq!(
            command(&s(&[]), Ok("/h".to_owned())).map(|g| g.dir),
            Ok("/h/.cache/paperline/reflib/reference".into())
        );
    }

    #[test]
    fn bad_arguments_exit_2_without_starting_cargo() {
        let (code, out, err) = run(&s(&["gen-library", "--shape", "huge"]));
        assert_eq!((code, out.as_str()), (2, ""));
        assert!(
            err.starts_with("gen-library: unknown shape `huge`")
                && err.contains("usage: cargo xtask gen-library"),
            "{err}"
        );
    }
}
