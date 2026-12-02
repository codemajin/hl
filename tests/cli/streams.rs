//! Errors writing to stdout and stderr: full disks, closed pipes and a
//! closed stdout.

#[cfg(unix)]
use std::fs;

use crate::common::raw_hl;
#[cfg(unix)]
use crate::common::{fixture, strip_sgr, tempdir, write_files};

#[cfg(target_os = "linux")]
#[test]
fn reports_write_errors_without_blaming_the_input() {
    let full = fs::File::create("/dev/full").unwrap();
    let output = raw_hl(&[])
        .arg(fixture("sample.rs"))
        .arg(fixture("sample.toml"))
        .stdout(full)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "hl: write error: No space left on device\n"
    );
}

/// The info commands that print something and exit without reading the
/// inputs. `--clear-cache`, which prints nothing, is tested on its own.
const PRINTING_INFO_COMMANDS: [&[&str]; 5] = [
    &["--completions", "zsh"],
    &["--man"],
    &["--list-languages"],
    &["--list-themes"],
    &["--build-cache"],
];

/// `raw_hl` with stderr captured.
fn raw_hl_capturing_stderr(args: &[&str]) -> std::process::Command {
    let mut cmd = raw_hl(args);
    cmd.stderr(std::process::Stdio::piped());
    cmd
}

#[cfg(target_os = "linux")]
#[test]
fn reports_write_errors_of_info_commands() {
    for args in PRINTING_INFO_COMMANDS {
        let output = raw_hl_capturing_stderr(args)
            .stdout(fs::File::create("/dev/full").unwrap())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stderr),
            "hl: write error: No space left on device\n",
            "{args:?}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn clear_cache_succeeds_when_stdout_is_full() {
    let output = raw_hl_capturing_stderr(&["--clear-cache"])
        .stdout(fs::File::create("/dev/full").unwrap())
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
}

#[test]
fn info_commands_stop_quietly_when_the_pipe_closes() {
    for args in PRINTING_INFO_COMMANDS {
        let mut child = raw_hl_capturing_stderr(args)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stdout.take());
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{args:?}");
        assert_eq!(String::from_utf8_lossy(&output.stderr), "", "{args:?}");
    }
}

/// A pipe whose reading end is already closed, so writing to it fails with
/// a broken pipe.
#[cfg(unix)]
fn closed_pipe() -> std::io::PipeWriter {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    writer
}

#[cfg(unix)]
#[test]
fn keeps_the_exit_code_when_stderr_is_a_closed_pipe() {
    let status = raw_hl(&["nonexistent-file"])
        .stderr(closed_pipe())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(1));
}

/// The warnings about the config file come before any output.
#[cfg(unix)]
#[test]
fn prints_the_input_when_warnings_cannot_be_written() {
    let dir = tempdir();
    let config = write_files(dir.path(), &[("config.toml", "foo = 1\n")]);
    let output = raw_hl(&["--theme", "nope", "--color=always"])
        .arg(fixture("sample.toml"))
        .env("HL_CONFIG", &config[0])
        .stderr(closed_pipe())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        strip_sgr(&output.stdout),
        fs::read(fixture("sample.toml")).unwrap()
    );
}

/// `cmd` with its stdout closed, as with `hl >&-`.
#[cfg(unix)]
#[expect(unsafe_code, reason = "`pre_exec` runs code in the forked child")]
fn with_closed_stdout(cmd: &mut std::process::Command) -> &mut std::process::Command {
    use std::os::{
        fd::{FromRawFd, OwnedFd},
        unix::process::CommandExt,
    };
    // SAFETY: fd 1 of the child is not used by anything else before exec,
    // and closing it is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| {
            drop(OwnedFd::from_raw_fd(1));
            Ok(())
        })
    }
}

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
#[test]
fn reports_a_closed_stdout_as_a_write_error() {
    let sample = fixture("sample.toml");
    let highlighting_args: &[&str] = &[sample.to_str().unwrap()];
    for args in PRINTING_INFO_COMMANDS
        .into_iter()
        .chain([highlighting_args])
    {
        let output = with_closed_stdout(&mut raw_hl_capturing_stderr(args))
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stderr),
            "hl: write error: Bad file descriptor\n",
            "{args:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn clear_cache_does_not_need_stdout() {
    let output = with_closed_stdout(&mut raw_hl_capturing_stderr(&["--clear-cache"]))
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
}
