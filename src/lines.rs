use std::io::{self, BufRead, Write};

use crate::color::RESET;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Numbering {
    None,
    /// `-n`: number every output line.
    All,
    /// `-b`: number non-empty output lines.
    NonBlank,
}

/// Which characters `write_visible` makes visible (`cat -v`, `-E`, `-T`).
#[derive(Debug, Clone, Copy, Default)]
pub struct Visibility {
    pub nonprinting: bool,
    pub ends: bool,
    pub tabs: bool,
}

impl Visibility {
    pub fn any(self) -> bool {
        self.nonprinting || self.ends || self.tabs
    }
}

/// The lines of each input to print (`--line-range`), 1-based and inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineRange {
    pub first: u64,
    /// `None` runs to the end of the input.
    pub last: Option<u64>,
}

impl LineRange {
    fn contains(self, line: u64) -> bool {
        line >= self.first && self.last.is_none_or(|last| line <= last)
    }
}

/// The lines of each input to show with a background (`--highlight-line`).
#[derive(Debug, Clone)]
pub struct LineHighlight {
    pub ranges: Vec<LineRange>,
    /// The escape sequence that sets the background.
    pub sgr: String,
}

impl LineHighlight {
    fn contains(&self, line: u64) -> bool {
        self.ranges.iter().any(|r| r.contains(line))
    }
}

/// Where the output is within the current line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinePosition {
    /// Before the first byte of a line.
    LineStart,
    /// Inside a line, which is being printed or skipped.
    InLine { printing: bool },
}

/// Line numbering and blank-line squeezing, carried across input files like
/// `cat` does (a file without a trailing newline continues into the next one).
///
/// With a line range, each input is counted on its own instead, and the line
/// numbers are those of the input, including the lines outside the range.
/// Highlighted lines are also those of each input, but leave the numbering
/// as it is.
pub struct LineState {
    numbering: Numbering,
    squeeze_blank: bool,
    range: Option<LineRange>,
    highlight: Option<LineHighlight>,
    line_number: u64,
    /// Lines started in the current input.
    input_line_count: u64,
    prev_was_blank: bool,
    /// Whether the current line was started with the highlight background.
    highlighted: bool,
    position: LinePosition,
}

impl LineState {
    pub fn new(numbering: Numbering, squeeze_blank: bool, range: Option<LineRange>) -> Self {
        Self {
            numbering,
            squeeze_blank,
            range,
            highlight: None,
            line_number: 0,
            input_line_count: 0,
            prev_was_blank: false,
            highlighted: false,
            position: LinePosition::LineStart,
        }
    }

    /// Shows the lines of `highlight` with its background.
    pub fn with_highlight(mut self, highlight: LineHighlight) -> Self {
        self.highlight = Some(highlight);
        self
    }

    /// True when lines pass through without numbering, squeezing, a range or
    /// highlighting.
    pub fn is_passthrough(&self) -> bool {
        self.numbering == Numbering::None
            && !self.squeeze_blank
            && self.range.is_none()
            && self.highlight.is_none()
    }

    /// True when the rest of the current input is past the line range, so
    /// it does not need to be read.
    pub fn is_past_range(&self) -> bool {
        self.position == LinePosition::LineStart
            && self
                .range_last()
                .is_some_and(|last| self.input_line_count >= last)
    }

    /// The last line of each input to print, if the line range has an end.
    pub fn range_last(&self) -> Option<u64> {
        self.range.and_then(|r| r.last)
    }

    /// Called before each input. With a line range, ends a line left
    /// unfinished by the previous input and restarts the counting, so that
    /// the range and the line numbers apply to each input on its own.
    /// Otherwise only the counting of the input lines restarts, which
    /// highlighted lines use; a line left unfinished continues as line 1 of
    /// the new input.
    pub fn start_input(&mut self, out: &mut impl Write) -> io::Result<()> {
        if self.range.is_some() {
            self.end_unfinished_line(out)?;
            self.line_number = 0;
            self.input_line_count = 0;
        } else {
            self.input_line_count = u64::from(self.position != LinePosition::LineStart);
        }
        Ok(())
    }

    /// Called with each chunk of a line, the last of which ends with the
    /// newline (if the line has one). Writes the line number if one is due
    /// and returns whether the line should be printed.
    pub fn enter_chunk(&mut self, line: &[u8], out: &mut impl Write) -> io::Result<bool> {
        let printing = match self.position {
            LinePosition::LineStart => self.start_line(line, out)?,
            LinePosition::InLine { printing } => printing,
        };
        self.position = if line.ends_with(b"\n") {
            LinePosition::LineStart
        } else {
            LinePosition::InLine { printing }
        };
        Ok(printing)
    }

    /// Handles the first chunk of a line: writes the line number if one is
    /// due and returns whether the line should be printed.
    fn start_line(&mut self, line: &[u8], out: &mut impl Write) -> io::Result<bool> {
        let blank = line == b"\n";
        let numbered = match self.numbering {
            Numbering::None => false,
            Numbering::All => true,
            Numbering::NonBlank => !blank,
        };
        self.highlighted = false;
        self.input_line_count += 1;
        if let Some(range) = self.range {
            // Skipped and squeezed lines are counted too, to keep the
            // numbers of the input.
            if numbered {
                self.line_number += 1;
            }
            if !range.contains(self.input_line_count) {
                return Ok(false);
            }
        }
        if blank && self.squeeze_blank && self.prev_was_blank {
            return Ok(false);
        }
        self.prev_was_blank = blank;
        if let Some(highlight) = &self.highlight
            && highlight.contains(self.input_line_count)
        {
            out.write_all(highlight.sgr.as_bytes())?;
            self.highlighted = true;
        }
        if numbered {
            if self.range.is_none() {
                self.line_number += 1;
            }
            write!(out, "{:>6}\t", self.line_number)?;
        }
        Ok(true)
    }

    /// Ends an unfinished line before something that is not part of the
    /// input (a header), so that it starts on its own line and squeezing
    /// does not reach across it.
    pub fn end_unfinished_line(&mut self, out: &mut impl Write) -> io::Result<()> {
        if self.position == (LinePosition::InLine { printing: true }) {
            out.write_all(b"\n")?;
        }
        self.position = LinePosition::LineStart;
        self.prev_was_blank = false;
        Ok(())
    }

    /// Called after input was copied without going through `enter_chunk`,
    /// with whether its last byte was a newline.
    fn passed_through(&mut self, ends_line: bool) {
        self.position = if ends_line {
            LinePosition::LineStart
        } else {
            LinePosition::InLine { printing: true }
        };
    }

    /// Writes a chunk of the current line as it is, ending the highlight
    /// background before the newline. A chunk without a newline leaves the
    /// background on for the rest of the line.
    pub fn write_raw(&self, line: &[u8], out: &mut impl Write) -> io::Result<()> {
        match line.strip_suffix(b"\n").filter(|_| self.highlighted) {
            Some(body) => {
                out.write_all(body)?;
                out.write_all(RESET.as_bytes())?;
                out.write_all(b"\n")
            }
            None => out.write_all(line),
        }
    }

    /// Called at the end of an input. Ends the highlight background of a
    /// line left unfinished by `write_raw`.
    pub fn end_input(&self, out: &mut impl Write) -> io::Result<()> {
        if self.highlighted && self.position == (LinePosition::InLine { printing: true }) {
            out.write_all(RESET.as_bytes())?;
        }
        Ok(())
    }
}

/// The most bytes `write_plain` reads into memory at once. Longer lines
/// are handled in chunks, so memory does not grow with the line length.
const CHUNK_BYTES: usize = 64 * 1024;

/// Copies `reader` without highlighting, applying numbering, squeezing, the
/// line range and `cat -v` style notation as requested.
pub fn write_plain(
    reader: &mut impl BufRead,
    out: &mut impl Write,
    lines: &mut LineState,
    visibility: Visibility,
) -> io::Result<()> {
    write_plain_chunked(reader, out, lines, visibility, CHUNK_BYTES)
}

fn write_plain_chunked(
    reader: &mut impl BufRead,
    out: &mut impl Write,
    lines: &mut LineState,
    visibility: Visibility,
    max_bytes: usize,
) -> io::Result<()> {
    if lines.is_passthrough() && !visibility.any() {
        return copy_through(reader, out, lines);
    }
    let mut buf = Vec::new();
    loop {
        if lines.is_past_range() {
            return Ok(());
        }
        buf.clear();
        if read_chunk(reader, &mut buf, max_bytes)? == 0 {
            return lines.end_input(out);
        }
        if !lines.enter_chunk(&buf, out)? {
            continue;
        }
        if visibility.any() {
            write_visible(&buf, visibility, out)?;
        } else {
            lines.write_raw(&buf, out)?;
        }
    }
}

/// Copies `reader` as it is, like `io::copy`, and tells `lines` whether the
/// last byte ended a line, so that a header after it starts on its own line.
fn copy_through(
    reader: &mut impl BufRead,
    out: &mut impl Write,
    lines: &mut LineState,
) -> io::Result<()> {
    let mut last = None;
    loop {
        // The outer `?` is for reading, the inner one for writing.
        let len = with_filled_buf(reader, |available| -> io::Result<usize> {
            out.write_all(available)?;
            last = available.last().copied().or(last);
            Ok(available.len())
        })??;
        if len == 0 {
            break;
        }
        reader.consume(len);
    }
    if let Some(byte) = last {
        lines.passed_through(byte == b'\n');
    }
    Ok(())
}

/// Reads up to and including the next newline like `read_until(b'\n')`, but
/// reads at most `max_bytes`. A CRLF is not split: when the chunk would end
/// between `\r` and `\n`, the `\n` is taken too, so `-E` still sees the
/// line ending as a whole. Returns the number of bytes read.
fn read_chunk(reader: &mut impl BufRead, buf: &mut Vec<u8>, max_bytes: usize) -> io::Result<usize> {
    debug_assert!(max_bytes > 0, "a zero max_bytes reads nothing");
    let mut read = 0;
    while read < max_bytes {
        let (n, newline) = with_filled_buf(reader, |available| {
            let room = &available[..available.len().min(max_bytes - read)];
            let (n, newline) = match room.iter().position(|&b| b == b'\n') {
                Some(i) => (i + 1, true),
                None => (room.len(), false),
            };
            buf.extend_from_slice(&room[..n]);
            (n, newline)
        })?;
        if n == 0 {
            // The end of the input.
            return Ok(read);
        }
        reader.consume(n);
        read += n;
        if newline {
            return Ok(read);
        }
    }
    if buf.ends_with(b"\r") {
        let next = with_filled_buf(reader, |available| available.first().copied())?;
        if next == Some(b'\n') {
            buf.push(b'\n');
            reader.consume(1);
            read += 1;
        }
    }
    Ok(read)
}

/// Calls `f` with the buffer of `reader`, filled by `fill_buf`, which is
/// tried again when a signal interrupts the read, as `read_until` does. An
/// empty buffer is the end of the input.
///
/// It takes `f` rather than returning the buffer, because the borrow
/// checker (without Polonius) does not let a loop return a borrow that the
/// next round borrows again. Calling `fill_buf` once more after the loop
/// would read again at the end of the input, so that a terminal would need
/// a second ^D.
fn with_filled_buf<T>(reader: &mut impl BufRead, f: impl FnOnce(&[u8]) -> T) -> io::Result<T> {
    loop {
        match reader.fill_buf() {
            Ok(available) => return Ok(f(available)),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Writes one line using `cat -v` / `-E` / `-T` notation.
pub fn write_visible(line: &[u8], visibility: Visibility, out: &mut impl Write) -> io::Result<()> {
    let (body, newline) = match line.strip_suffix(b"\n") {
        Some(body) => (body, true),
        None => (line, false),
    };
    // Like coreutils 9.x, `-E` shows a CRLF ending as `^M$` even without `-v`.
    let (body, cr) = match body.strip_suffix(b"\r") {
        Some(rest) if visibility.ends && newline => (rest, true),
        _ => (body, false),
    };
    for &b in body {
        match b {
            b'\t' if visibility.tabs => out.write_all(b"^I")?,
            b'\t' => out.write_all(b"\t")?,
            _ if visibility.nonprinting => write_nonprinting(b, out)?,
            _ => out.write_all(&[b])?,
        }
    }
    if cr {
        out.write_all(b"^M")?;
    }
    if newline {
        if visibility.ends {
            out.write_all(b"$")?;
        }
        out.write_all(b"\n")?;
    }
    Ok(())
}

fn write_nonprinting(b: u8, out: &mut impl Write) -> io::Result<()> {
    let (meta, c) = if b >= 0x80 {
        (true, b - 0x80)
    } else {
        (false, b)
    };
    if meta {
        out.write_all(b"M-")?;
    }
    match c {
        0x00..=0x1f => out.write_all(&[b'^', c + 0x40]),
        0x7f => out.write_all(b"^?"),
        _ => out.write_all(&[c]),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufReader, Cursor};

    use super::*;
    use crate::test_support::Chunked;

    fn plain(input: &[u8], lines: &mut LineState, visibility: Visibility) -> Vec<u8> {
        let mut out = Vec::new();
        write_plain(&mut Cursor::new(input), &mut out, lines, visibility).unwrap();
        out
    }

    fn line_state(numbering: Numbering, range: Option<LineRange>) -> LineState {
        LineState::new(numbering, false, range)
    }

    #[test]
    fn passes_bytes_through_unchanged() {
        let input = b"a\n\xffb";
        let mut lines = line_state(Numbering::None, None);
        assert_eq!(plain(input, &mut lines, Visibility::default()), input);
    }

    #[test]
    fn ends_a_line_left_open_by_passthrough_before_a_header() {
        let mut lines = line_state(Numbering::None, None);
        let mut out = plain(b"a\nb", &mut lines, Visibility::default());
        lines.end_unfinished_line(&mut out).unwrap();
        assert_eq!(out, b"a\nb\n");
    }

    #[test]
    fn adds_nothing_after_a_finished_or_empty_passthrough() {
        for input in [&b"a\n"[..], b""] {
            let mut lines = line_state(Numbering::None, None);
            let mut out = plain(input, &mut lines, Visibility::default());
            lines.end_unfinished_line(&mut out).unwrap();
            assert_eq!(out, input, "input {input:?}");
        }
    }

    #[test]
    fn writes_nothing_for_empty_input() {
        let mut lines = line_state(Numbering::All, None);
        assert_eq!(plain(b"", &mut lines, Visibility::default()), b"");
    }

    #[test]
    fn numbers_every_line_and_keeps_a_missing_newline() {
        let mut lines = line_state(Numbering::All, None);
        assert_eq!(
            plain(b"a\n\nb", &mut lines, Visibility::default()),
            b"     1\ta\n     2\t\n     3\tb"
        );
    }

    #[test]
    fn numbers_only_non_blank_lines() {
        let mut lines = line_state(Numbering::NonBlank, None);
        assert_eq!(
            plain(b"a\n\nb\n", &mut lines, Visibility::default()),
            b"     1\ta\n\n     2\tb\n"
        );
    }

    #[test]
    fn squeezes_blank_lines() {
        let mut lines = LineState::new(Numbering::None, true, None);
        assert_eq!(
            plain(b"a\n\n\n\nb\n", &mut lines, Visibility::default()),
            b"a\n\nb\n"
        );
    }

    #[test]
    fn stops_reading_after_the_line_range() {
        let range = LineRange {
            first: 2,
            last: Some(3),
        };
        let mut lines = line_state(Numbering::All, Some(range));
        let mut reader = Cursor::new(&b"a\nb\nc\nd\n"[..]);
        let mut out = Vec::new();
        write_plain(&mut reader, &mut out, &mut lines, Visibility::default()).unwrap();
        assert_eq!(out, b"     2\tb\n     3\tc\n");
        assert_eq!(reader.position(), 6, "read past the range");
    }

    #[test]
    fn prints_an_open_line_range_to_the_end() {
        let range = LineRange {
            first: 3,
            last: None,
        };
        let mut lines = line_state(Numbering::All, Some(range));
        assert_eq!(
            plain(b"a\nb\nc\nd\n", &mut lines, Visibility::default()),
            b"     3\tc\n     4\td\n"
        );
    }

    #[test]
    fn continues_an_unfinished_line_into_the_next_input() {
        let mut lines = line_state(Numbering::All, None);
        let mut out = plain(b"a", &mut lines, Visibility::default());
        lines.start_input(&mut out).unwrap();
        out.extend(plain(b"b\n", &mut lines, Visibility::default()));
        assert_eq!(out, b"     1\tab\n");
    }

    fn highlight(ranges: &[LineRange]) -> LineHighlight {
        LineHighlight {
            ranges: ranges.to_vec(),
            sgr: "<bg>".to_string(),
        }
    }

    fn single_line(n: u64) -> LineRange {
        LineRange {
            first: n,
            last: Some(n),
        }
    }

    #[test]
    fn highlights_the_line_and_its_number() {
        let mut lines =
            line_state(Numbering::All, None).with_highlight(highlight(&[single_line(2)]));
        assert_eq!(
            plain(b"a\nb\nc", &mut lines, Visibility::default()),
            b"     1\ta\n<bg>     2\tb\x1b[0m\n     3\tc"
        );
    }

    #[test]
    fn ends_the_highlight_on_a_line_without_newline() {
        let mut lines =
            line_state(Numbering::None, None).with_highlight(highlight(&[single_line(1)]));
        assert_eq!(
            plain(b"a", &mut lines, Visibility::default()),
            b"<bg>a\x1b[0m"
        );
    }

    #[test]
    fn resets_once_after_the_last_chunk_of_a_line() {
        let mut lines =
            line_state(Numbering::None, None).with_highlight(highlight(&[single_line(1)]));
        let mut out = Vec::new();
        for chunk in [&b"bb"[..], b"bb", b"b\n"] {
            assert!(lines.enter_chunk(chunk, &mut out).unwrap());
            lines.write_raw(chunk, &mut out).unwrap();
        }
        assert_eq!(out, b"<bg>bbbbb\x1b[0m\n");
    }

    #[test]
    fn resets_at_the_end_of_an_input_without_newline() {
        let mut lines =
            line_state(Numbering::None, None).with_highlight(highlight(&[single_line(1)]));
        let mut out = Vec::new();
        for chunk in [&b"bb"[..], b"bb"] {
            assert!(lines.enter_chunk(chunk, &mut out).unwrap());
            lines.write_raw(chunk, &mut out).unwrap();
        }
        lines.end_input(&mut out).unwrap();
        assert_eq!(out, b"<bg>bbbb\x1b[0m");
    }

    #[test]
    fn does_not_reset_at_the_end_of_an_input_without_highlight() {
        let mut lines =
            line_state(Numbering::None, None).with_highlight(highlight(&[single_line(2)]));
        let mut out = Vec::new();
        assert!(lines.enter_chunk(b"a", &mut out).unwrap());
        lines.write_raw(b"a", &mut out).unwrap();
        lines.end_input(&mut out).unwrap();
        assert_eq!(out, b"a");
    }

    #[test]
    fn does_not_highlight_skipped_or_squeezed_lines() {
        let range = LineRange {
            first: 2,
            last: None,
        };
        let squeezed = LineRange {
            first: 3,
            last: Some(4),
        };
        let mut lines = LineState::new(Numbering::None, true, Some(range))
            .with_highlight(highlight(&[single_line(1), squeezed]));
        assert_eq!(
            plain(b"a\n\n\n\n", &mut lines, Visibility::default()),
            b"\n"
        );
    }

    #[test]
    fn highlights_the_lines_of_each_input() {
        let mut lines =
            line_state(Numbering::All, None).with_highlight(highlight(&[single_line(2)]));
        let mut out = Vec::new();
        for input in [&b"a\nb\n"[..], b"c\nd\n"] {
            lines.start_input(&mut out).unwrap();
            out.extend(plain(input, &mut lines, Visibility::default()));
        }
        assert_eq!(
            out,
            b"     1\ta\n<bg>     2\tb\x1b[0m\n     3\tc\n<bg>     4\td\x1b[0m\n"
        );
    }

    #[test]
    fn counts_an_unfinished_line_as_line_1_of_the_next_input() {
        let mut lines =
            line_state(Numbering::None, None).with_highlight(highlight(&[single_line(2)]));
        let mut out = Vec::new();
        for input in [&b"a"[..], b"b\nc\n"] {
            lines.start_input(&mut out).unwrap();
            out.extend(plain(input, &mut lines, Visibility::default()));
        }
        assert_eq!(out, b"ab\n<bg>c\x1b[0m\n");
    }

    /// Read errors in each way `write_plain` reads: copied as is, a line at
    /// a time (`-n`), with `-E`, and in chunks of 4 bytes, which ends a chunk
    /// on the `\r` of `abc\r\n` and so looks ahead for the `\n`.
    #[test]
    fn retries_an_interrupted_read_and_passes_other_errors_on() {
        const INPUT: &[u8] = b"abc\r\nd\n";
        let ends = Visibility {
            ends: true,
            ..Visibility::default()
        };
        let modes = [
            (
                "passthrough",
                Numbering::None,
                Visibility::default(),
                CHUNK_BYTES,
            ),
            ("-n", Numbering::All, Visibility::default(), CHUNK_BYTES),
            ("-E", Numbering::None, ends, CHUNK_BYTES),
            ("-E in chunks of 4", Numbering::None, ends, 4),
        ];
        for (name, numbering, visibility, max_bytes) in modes {
            let run = |reader: Chunked| {
                let mut out = Vec::new();
                let mut lines = line_state(numbering, None);
                // One byte per read, so each `fill_buf` is one read of `Chunked`.
                let mut reader = BufReader::new(reader);
                write_plain_chunked(&mut reader, &mut out, &mut lines, visibility, max_bytes)
                    .map(|()| out)
            };
            let expected = run(Chunked::one_byte(INPUT)).unwrap();
            // The last read is the one at the end of the input.
            for call in 0..=INPUT.len() {
                let interrupted =
                    Chunked::one_byte(INPUT).fail_at(call, io::ErrorKind::Interrupted);
                assert_eq!(
                    run(interrupted).unwrap(),
                    expected,
                    "{name}: interrupted read {call}"
                );
                let failed = Chunked::one_byte(INPUT).fail_at(call, io::ErrorKind::Other);
                let error = run(failed).expect_err(&format!("{name}: failed read {call}"));
                assert_eq!(error.kind(), io::ErrorKind::Other, "{name}: read {call}");
            }
        }
    }

    /// What `write_nonprinting` writes for each byte, as `cat -v` does
    /// (which leaves tab and newline alone before it gets here).
    #[rustfmt::skip]
    const NONPRINTING: [&str; 256] = [
        // 0x00-0x0f
        "^@", "^A", "^B", "^C", "^D", "^E", "^F", "^G",
        "^H", "^I", "^J", "^K", "^L", "^M", "^N", "^O",
        // 0x10-0x1f
        "^P", "^Q", "^R", "^S", "^T", "^U", "^V", "^W",
        "^X", "^Y", "^Z", "^[", "^\\", "^]", "^^", "^_",
        // 0x20-0x2f
        " ", "!", "\"", "#", "$", "%", "&", "'",
        "(", ")", "*", "+", ",", "-", ".", "/",
        // 0x30-0x3f
        "0", "1", "2", "3", "4", "5", "6", "7",
        "8", "9", ":", ";", "<", "=", ">", "?",
        // 0x40-0x4f
        "@", "A", "B", "C", "D", "E", "F", "G",
        "H", "I", "J", "K", "L", "M", "N", "O",
        // 0x50-0x5f
        "P", "Q", "R", "S", "T", "U", "V", "W",
        "X", "Y", "Z", "[", "\\", "]", "^", "_",
        // 0x60-0x6f
        "`", "a", "b", "c", "d", "e", "f", "g",
        "h", "i", "j", "k", "l", "m", "n", "o",
        // 0x70-0x7f
        "p", "q", "r", "s", "t", "u", "v", "w",
        "x", "y", "z", "{", "|", "}", "~", "^?",
        // 0x80-0x8f
        "M-^@", "M-^A", "M-^B", "M-^C", "M-^D", "M-^E", "M-^F", "M-^G",
        "M-^H", "M-^I", "M-^J", "M-^K", "M-^L", "M-^M", "M-^N", "M-^O",
        // 0x90-0x9f
        "M-^P", "M-^Q", "M-^R", "M-^S", "M-^T", "M-^U", "M-^V", "M-^W",
        "M-^X", "M-^Y", "M-^Z", "M-^[", "M-^\\", "M-^]", "M-^^", "M-^_",
        // 0xa0-0xaf
        "M- ", "M-!", "M-\"", "M-#", "M-$", "M-%", "M-&", "M-'",
        "M-(", "M-)", "M-*", "M-+", "M-,", "M--", "M-.", "M-/",
        // 0xb0-0xbf
        "M-0", "M-1", "M-2", "M-3", "M-4", "M-5", "M-6", "M-7",
        "M-8", "M-9", "M-:", "M-;", "M-<", "M-=", "M->", "M-?",
        // 0xc0-0xcf
        "M-@", "M-A", "M-B", "M-C", "M-D", "M-E", "M-F", "M-G",
        "M-H", "M-I", "M-J", "M-K", "M-L", "M-M", "M-N", "M-O",
        // 0xd0-0xdf
        "M-P", "M-Q", "M-R", "M-S", "M-T", "M-U", "M-V", "M-W",
        "M-X", "M-Y", "M-Z", "M-[", "M-\\", "M-]", "M-^", "M-_",
        // 0xe0-0xef
        "M-`", "M-a", "M-b", "M-c", "M-d", "M-e", "M-f", "M-g",
        "M-h", "M-i", "M-j", "M-k", "M-l", "M-m", "M-n", "M-o",
        // 0xf0-0xff
        "M-p", "M-q", "M-r", "M-s", "M-t", "M-u", "M-v", "M-w",
        "M-x", "M-y", "M-z", "M-{", "M-|", "M-}", "M-~", "M-^?",
    ];

    #[test]
    fn writes_every_byte_in_cat_v_notation() {
        for (b, expected) in (0..=u8::MAX).zip(NONPRINTING) {
            let mut out = Vec::new();
            write_nonprinting(b, &mut out).unwrap();
            assert_eq!(out, expected.as_bytes(), "byte {b:#04x}");
        }
    }

    /// `-E` shows a CR as `^M` only right before the newline.
    #[test]
    fn shows_a_cr_only_before_the_newline() {
        let ends = Visibility {
            ends: true,
            ..Visibility::default()
        };
        let ends_and_tabs = Visibility { tabs: true, ..ends };
        for (line, visibility, expected) in [
            (&b"a\r"[..], ends, &b"a\r"[..]),
            (b"a\r\r\n", ends, b"a\r^M$\n"),
            (b"a\rb\n", ends, b"a\rb$\n"),
            (b"\t\r\n", ends_and_tabs, b"^I^M$\n"),
        ] {
            let mut out = Vec::new();
            write_visible(line, visibility, &mut out).unwrap();
            assert_eq!(out, expected, "line {line:?}");
        }
    }

    #[test]
    fn shows_line_ends_without_adding_a_newline() {
        let visibility = Visibility {
            ends: true,
            ..Visibility::default()
        };
        let mut lines = line_state(Numbering::None, None);
        assert_eq!(plain(b"a\r\nb", &mut lines, visibility), b"a^M$\nb");
    }
    fn chunked(
        input: &[u8],
        lines: &mut LineState,
        visibility: Visibility,
        max_bytes: usize,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        write_plain_chunked(
            &mut Cursor::new(input),
            &mut out,
            lines,
            visibility,
            max_bytes,
        )
        .unwrap();
        out
    }

    /// Checks that reading in chunks of every small size gives the same
    /// output as reading each line at once.
    fn assert_same_in_chunks(
        input: &[u8],
        new_lines: impl Fn() -> LineState,
        visibility: Visibility,
    ) {
        let whole = chunked(input, &mut new_lines(), visibility, usize::MAX);
        for max_bytes in 1..=5 {
            assert_eq!(
                chunked(input, &mut new_lines(), visibility, max_bytes),
                whole,
                "chunks of {max_bytes} bytes"
            );
        }
    }

    const LONG_LINES: &[u8] = b"abcdefghij\n\n\n\nab\tc\x01\xffdefgh\r\nxy\r\r\nlast line";

    #[test]
    fn numbers_long_lines_read_in_chunks() {
        assert_same_in_chunks(
            LONG_LINES,
            || line_state(Numbering::All, None),
            Visibility::default(),
        );
    }

    #[test]
    fn squeezes_and_numbers_non_blank_long_lines_read_in_chunks() {
        assert_same_in_chunks(
            LONG_LINES,
            || LineState::new(Numbering::NonBlank, true, None),
            Visibility::default(),
        );
    }

    #[test]
    fn shows_nonprinting_characters_of_long_lines_read_in_chunks() {
        let visibility = Visibility {
            nonprinting: true,
            ends: true,
            tabs: true,
        };
        assert_same_in_chunks(LONG_LINES, || line_state(Numbering::None, None), visibility);
    }

    #[test]
    fn shows_crlf_endings_split_by_chunks() {
        let visibility = Visibility {
            ends: true,
            ..Visibility::default()
        };
        assert_same_in_chunks(LONG_LINES, || line_state(Numbering::None, None), visibility);
        assert_eq!(
            chunked(
                b"abc\r\n",
                &mut line_state(Numbering::None, None),
                visibility,
                4
            ),
            b"abc^M$\n"
        );
    }

    #[test]
    fn highlights_long_lines_read_in_chunks() {
        for input in [LONG_LINES, b"abcdefghij\n"] {
            assert_same_in_chunks(
                input,
                || {
                    line_state(Numbering::All, None).with_highlight(highlight(&[
                        single_line(1),
                        single_line(5),
                        single_line(7),
                    ]))
                },
                Visibility::default(),
            );
        }
    }

    #[test]
    fn applies_the_line_range_to_long_lines_read_in_chunks() {
        let range = LineRange {
            first: 2,
            last: Some(5),
        };
        assert_same_in_chunks(
            LONG_LINES,
            || line_state(Numbering::All, Some(range)),
            Visibility::default(),
        );
    }

    #[test]
    fn reads_a_chunk_up_to_the_limit_or_the_newline() {
        let mut reader = Cursor::new(&b"abcdef\ngh"[..]);
        let mut chunks = Vec::new();
        loop {
            let mut buf = Vec::new();
            if read_chunk(&mut reader, &mut buf, 4).unwrap() == 0 {
                break;
            }
            chunks.push(buf);
        }
        assert_eq!(chunks, [&b"abcd"[..], b"ef\n", b"gh"]);
    }

    /// A sink that records the largest single write, which is the most
    /// `write_plain` holds of a line at once.
    #[derive(Default)]
    struct LargestWrite {
        written: Vec<u8>,
        largest: usize,
    }

    impl Write for LargestWrite {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.largest = self.largest.max(buf.len());
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A huge line without a newline is read `CHUNK_BYTES` at a time, not
    /// all at once, so memory does not grow with the line (issue 024).
    #[test]
    fn holds_at_most_a_chunk_of_a_huge_line() {
        let input = vec![b'x'; 4 * CHUNK_BYTES + 1];
        let mut reader = Cursor::new(&input[..]);
        let mut out = LargestWrite::default();
        let mut lines = line_state(Numbering::All, None);
        write_plain(&mut reader, &mut out, &mut lines, Visibility::default()).unwrap();
        assert_eq!(out.largest, CHUNK_BYTES);
        let mut expected = b"     1\t".to_vec();
        expected.extend_from_slice(&input);
        assert!(out.written == expected, "output differs");

        let mut reader = Cursor::new(&input[..]);
        let mut sizes = Vec::new();
        loop {
            let mut buf = Vec::new();
            match read_chunk(&mut reader, &mut buf, CHUNK_BYTES).unwrap() {
                0 => break,
                n => sizes.push(n),
            }
        }
        assert_eq!(
            sizes,
            [CHUNK_BYTES, CHUNK_BYTES, CHUNK_BYTES, CHUNK_BYTES, 1]
        );
    }

    #[test]
    fn does_not_split_a_crlf_between_chunks() {
        let mut reader = Cursor::new(&b"abc\r\nd\r"[..]);
        let mut buf = Vec::new();
        assert_eq!(read_chunk(&mut reader, &mut buf, 4).unwrap(), 5);
        assert_eq!(buf, b"abc\r\n");
        buf.clear();
        assert_eq!(read_chunk(&mut reader, &mut buf, 2).unwrap(), 2);
        assert_eq!(buf, b"d\r");
    }
}
