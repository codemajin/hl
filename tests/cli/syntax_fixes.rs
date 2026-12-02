//! The fixes for the bundled syntaxes that used to hang (see `build.rs`):
//! JavaScript on a comment after an expression, and Scala on an operator
//! after `@` in a type.

use std::time::Duration;

use crate::common::{has_csi, hl, strip_sgr, tempdir, write_files};

/// Asserts that `hl` with `args` colors `input` in time, without a warning
/// (as it gives when a line takes longer than 3 seconds) and without
/// changing the text.
fn assert_highlights_in_time(args: &[&str], input: &str) {
    let out = hl()
        .args(["--color", "always"])
        .args(args)
        .write_stdin(input)
        .timeout(Duration::from_secs(10))
        .assert()
        .success()
        .stderr("")
        .get_output()
        .stdout
        .clone();
    assert!(has_csi(&out), "{out:?}");
    assert_eq!(strip_sgr(&out), input.as_bytes());
}

#[test]
fn highlights_a_comment_after_an_expression_in_javascript() {
    assert_highlights_in_time(&["-l", "js"], "x /*");
    assert_highlights_in_time(&["-l", "js"], "foo /* comment */\n");
    assert_highlights_in_time(&["-l", "JavaScript (Rails)"], "a /* c */\n");
    assert_highlights_in_time(&["-l", "html"], "<script>\nx /*\n</script>\n");
    assert_highlights_in_time(&["-l", "md"], "```js\nx /*\n```\n");
    // Detected from the first line rather than given.
    assert_highlights_in_time(&[], "<html {t\r/*");
}

#[test]
fn highlights_a_comment_after_an_expression_detected_by_extension() {
    let dir = tempdir();
    let file = write_files(dir.path(), &[("t.js", "x /*")]);
    let out = hl()
        .args(["--color", "always"])
        .args(&file)
        .timeout(Duration::from_secs(10))
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert!(has_csi(&out), "{out:?}");
    assert_eq!(strip_sgr(&out), b"x /*");
}

#[test]
fn highlights_an_operator_after_at_in_a_scala_type() {
    assert_highlights_in_time(&["-l", "scala"], ":a@<");
    assert_highlights_in_time(&["-l", "scala"], "type L = A @> B\n");
    assert_highlights_in_time(&["-l", "scala"], "x match { case y: A @> B => 1 }\n");
}
