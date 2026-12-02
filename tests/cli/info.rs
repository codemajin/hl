//! Commands that print information instead of the inputs, and the help.

use predicates::prelude::*;

use crate::common::{hl, hl_with_config, tempdir, write_files};

#[test]
fn lists_themes() {
    hl().arg("--list-themes")
        .assert()
        .success()
        .stdout(predicate::str::contains("base16-ocean.dark"));
}

/// The commands that print something and exit are taken one at a time.
#[test]
fn rejects_two_info_commands() {
    hl().args(["--list-themes", "--list-languages"])
        .assert()
        .code(2)
        .stdout("")
        .stderr(predicate::str::contains("cannot be used with"));
}

#[test]
fn prints_completions() {
    for shell in ["bash", "zsh", "fish"] {
        hl().args(["--completions", shell])
            .assert()
            .success()
            .stdout(predicate::str::contains("line-range"));
    }
}

#[test]
fn rejects_an_unknown_shell() {
    hl().args(["--completions", "nosuchshell"])
        .assert()
        .code(2)
        .stdout("");
}

/// Completions do not depend on the config file, like the man page.
#[test]
fn prints_completions_ignoring_the_config() {
    let dir = tempdir();
    let config = write_files(dir.path(), &[("config.toml", "theme = \"Nord\"\n")]);
    let expected = hl()
        .args(["--completions", "bash"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    hl_with_config(&config[0])
        .args(["--completions", "bash"])
        .assert()
        .success()
        .stderr("")
        .stdout(expected);
}

/// The man page shows the built-in defaults, not those of the config file.
#[test]
fn prints_the_man_page_ignoring_the_config() {
    let dir = tempdir();
    let config = write_files(dir.path(), &[("config.toml", "theme = \"Nord\"\n")]);
    hl_with_config(&config[0])
        .arg("--man")
        .assert()
        .success()
        .stdout(predicate::str::contains(".TH hl 1"))
        .stdout(predicate::str::contains(r"\-\-line\-range"))
        .stdout(predicate::str::contains(r"[default: base16\-ocean.dark]"));
}

/// Unlike the man page, the help shows the defaults of the config file.
#[test]
fn prints_help_with_config_defaults() {
    let dir = tempdir();
    let config = write_files(dir.path(), &[("config.toml", "theme = \"Nord\"\n")]);
    hl_with_config(&config[0])
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("[default: Nord]"));
}

/// The `--no-*` options are left out of `-h` to keep it short.
#[test]
fn shows_the_no_flags_only_in_long_help() {
    hl().arg("-h")
        .assert()
        .success()
        .stdout(predicate::str::contains("--no-number").not());
    hl().arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("--no-number"));
}
