//! The config file: where it is read from, what it can set, and how bad
//! entries are reported.

use std::fs;

use predicates::prelude::*;

use crate::common::{
    ANSI256, CSI, NOT_FOUND, TRUECOLOR, assert_depth, colored, fixture, hl, hl_with_config,
    tempdir, write_files,
};

#[test]
fn reads_the_config_from_xdg_config_home() {
    let dir = tempdir();
    write_files(dir.path(), &[("hl/config.toml", "color = \"always\"\n")]);
    hl().env("XDG_CONFIG_HOME", dir.path())
        .arg(fixture("sample.toml"))
        .assert()
        .success()
        .stderr("")
        .stdout(predicate::str::contains(CSI));
}

#[test]
fn hl_config_overrides_the_config_location() {
    let xdg = tempdir();
    write_files(xdg.path(), &[("hl/config.toml", "color = \"always\"\n")]);
    let dir = tempdir();
    let config = write_files(dir.path(), &[("config.toml", "color = \"never\"\n")]);
    hl_with_config(&config[0])
        .env("XDG_CONFIG_HOME", xdg.path())
        .args(["--color-depth", "256"])
        .arg(fixture("sample.toml"))
        .assert()
        .success()
        .stdout(predicate::str::contains(CSI).not());
}

/// The XDG spec says a relative path is invalid and must be ignored.
#[test]
fn ignores_a_relative_xdg_config_home() {
    let home = tempdir();
    write_files(
        home.path(),
        &[(".config/hl/config.toml", "color = \"always\"\n")],
    );
    // On Windows APPDATA comes before HOME.
    hl().env("HOME", home.path())
        .env("XDG_CONFIG_HOME", "relative")
        .env_remove("APPDATA")
        .arg(fixture("sample.toml"))
        .assert()
        .success()
        .stderr("")
        .stdout(predicate::str::contains(CSI));
}

/// Without `XDG_CONFIG_HOME`, Windows reads the config from `%APPDATA%\hl`.
#[cfg(windows)]
#[test]
fn reads_the_config_from_appdata() {
    let dir = tempdir();
    write_files(dir.path(), &[("hl/config.toml", "color = \"always\"\n")]);
    hl().env_remove("XDG_CONFIG_HOME")
        .env("APPDATA", dir.path())
        .arg(fixture("sample.toml"))
        .assert()
        .success()
        .stderr("")
        .stdout(predicate::str::contains(CSI));
}

#[test]
fn empty_hl_config_counts_as_unset() {
    let dir = tempdir();
    write_files(dir.path(), &[("hl/config.toml", "color = \"always\"\n")]);
    hl().env("XDG_CONFIG_HOME", dir.path())
        .env("HL_CONFIG", "")
        .arg(fixture("sample.toml"))
        .assert()
        .success()
        .stderr("")
        .stdout(predicate::str::contains(CSI));
}

#[test]
fn prints_nothing_extra_without_a_config_file() {
    let dir = tempdir();
    let content = fs::read(fixture("sample.toml")).unwrap();
    hl().env("XDG_CONFIG_HOME", dir.path())
        .arg(fixture("sample.toml"))
        .assert()
        .success()
        .stderr("")
        .stdout(content);
}

#[test]
fn warns_when_the_hl_config_file_is_missing() {
    let dir = tempdir();
    let content = fs::read(fixture("sample.toml")).unwrap();
    hl_with_config(&dir.path().join("missing.toml"))
        .arg(fixture("sample.toml"))
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "missing.toml: {NOT_FOUND}"
        )))
        .stdout(content);
}

#[test]
fn command_line_beats_env_beats_config() {
    let dir = tempdir();
    let config = write_files(
        dir.path(),
        &[("config.toml", "color-depth = \"truecolor\"\n")],
    );
    assert_depth(&mut hl_with_config(&config[0]), TRUECOLOR);
    assert_depth(
        hl_with_config(&config[0]).env("HL_COLOR_DEPTH", "256"),
        ANSI256,
    );
    assert_depth(
        hl_with_config(&config[0])
            .env("HL_COLOR_DEPTH", "256")
            .args(["--color-depth", "truecolor"]),
        TRUECOLOR,
    );
}

#[test]
fn command_line_color_beats_the_config() {
    let dir = tempdir();
    let config = write_files(dir.path(), &[("config.toml", "color = \"always\"\n")]);
    let content = fs::read(fixture("sample.toml")).unwrap();
    hl_with_config(&config[0])
        .args(["--color", "never"])
        .arg(fixture("sample.toml"))
        .assert()
        .success()
        .stdout(content);
}

#[test]
fn reads_the_theme_from_the_config() {
    let dir = tempdir();
    let config = write_files(dir.path(), &[("config.toml", "theme = \"Nord\"\n")]);
    let expected = colored(hl().args(["--theme", "Nord"]).arg(fixture("sample.toml")));
    let default = colored(hl().arg(fixture("sample.toml")));
    assert_ne!(expected, default);
    hl_with_config(&config[0])
        .args(["--color", "always"])
        .arg(fixture("sample.toml"))
        .assert()
        .success()
        .stderr("")
        .stdout(expected);
}

#[test]
fn env_theme_beats_the_config_theme() {
    let dir = tempdir();
    let config = write_files(dir.path(), &[("config.toml", "theme = \"Nord\"\n")]);
    let expected = colored(
        hl().args(["--theme", "Monokai Extended"])
            .arg(fixture("sample.toml")),
    );
    let nord = colored(hl().args(["--theme", "Nord"]).arg(fixture("sample.toml")));
    assert_ne!(expected, nord);
    let out = colored(
        hl_with_config(&config[0])
            .env("HL_THEME", "Monokai Extended")
            .arg(fixture("sample.toml")),
    );
    assert_eq!(out, expected);
}

#[test]
fn reads_sizes_from_the_config_as_integers_or_strings() {
    let dir = tempdir();
    let content = "fn main() {}\n".repeat(100);
    let path = write_files(dir.path(), &[("large.rs", &content)]);
    for size in ["64", "\"64\"", "\"1K\""] {
        let config = write_files(
            dir.path(),
            &[("config.toml", format!("max-size = {size}\n"))],
        );
        hl_with_config(&config[0])
            .args(["--color", "always"])
            .args(&path)
            .assert()
            .success()
            .stderr("")
            .stdout(content.clone());
    }
}

#[test]
fn ignores_a_broken_config_file() {
    let dir = tempdir();
    let config = write_files(
        dir.path(),
        &[("config.toml", "color = \"always\"\ntheme =\n")],
    );
    let content = fs::read(fixture("sample.toml")).unwrap();
    hl_with_config(&config[0])
        .arg(fixture("sample.toml"))
        .assert()
        .success()
        .stderr(predicate::str::contains("invalid TOML, ignoring the file"))
        .stdout(content);
}

#[test]
fn ignores_bad_config_entries_and_keeps_the_rest() {
    let dir = tempdir();
    let config = write_files(
        dir.path(),
        &[(
            "config.toml",
            "color = \"always\"\ncolor-depth = \"16\"\nnumber = 1\npaging = true\nhighlight = 1\n",
        )],
    );
    hl_with_config(&config[0])
        .arg(fixture("sample.toml"))
        .assert()
        .success()
        .stderr(
            predicate::str::contains("invalid value '16' for 'color-depth', ignoring it")
                .and(predicate::str::contains(
                    "'number' must be true or false, ignoring it",
                ))
                .and(predicate::str::contains(
                    "unknown key 'highlight', ignoring it",
                ))
                .and(predicate::str::contains(
                    "'paging' must be a string or an integer, ignoring it",
                )),
        )
        .stdout(predicate::str::contains(ANSI256));
}

#[test]
fn reads_flags_from_the_config() {
    let dir = tempdir();
    let created = write_files(
        dir.path(),
        &[
            ("config.toml", "number = true\nheader = true\n"),
            ("a.txt", "one\n\n"),
        ],
    );
    let (config, input) = (&created[0], &created[1]);
    hl_with_config(config)
        .arg(input)
        .assert()
        .success()
        .stderr("")
        .stdout(format!(
            "==> {} <==\n     1\tone\n     2\t\n",
            input.display()
        ));
}

#[test]
fn command_line_cancels_config_flags() {
    let dir = tempdir();
    let config = write_files(
        dir.path(),
        &[("config.toml", "number = true\nheader = true\n")],
    );
    let content = fs::read(fixture("sample.toml")).unwrap();
    hl_with_config(&config[0])
        .args(["--no-number", "--no-header"])
        .arg(fixture("sample.toml"))
        .assert()
        .success()
        .stderr("")
        .stdout(content);
}

#[test]
fn reports_an_invalid_env_value_by_its_name_with_a_config() {
    let dir = tempdir();
    let config = write_files(dir.path(), &[("config.toml", "color-depth = \"256\"\n")]);
    hl_with_config(&config[0])
        .env("HL_COLOR_DEPTH", "16")
        .arg(fixture("sample.toml"))
        .assert()
        .code(2)
        .stderr(
            predicate::str::contains("invalid value '16' for HL_COLOR_DEPTH")
                .and(predicate::str::contains("config.toml").not()),
        );
}

#[test]
fn warns_about_config_entries_of_the_wrong_type() {
    let dir = tempdir();
    for (content, warning) in [
        (
            "map-syntax = \"*.conf:INI\"\n",
            "'map-syntax' must be an array of strings",
        ),
        (
            "map-syntax = [1]\n",
            "'map-syntax' must be an array of strings",
        ),
        (
            "theme = [\"Nord\"]\n",
            "'theme' must be a string or an integer",
        ),
        ("number = [\"1\"]\n", "'number' must be true or false"),
        ("pager = [\"less\"]\n", "unknown key 'pager'"),
    ] {
        let config = write_files(dir.path(), &[("config.toml", content)]);
        hl_with_config(&config[0])
            .arg(fixture("sample.toml"))
            .assert()
            .success()
            .stderr(predicate::str::contains(warning));
    }
}
