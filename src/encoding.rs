use std::io::{self, Read};

pub const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

/// Starts with the UTF-16LE BOM, so it must be checked first.
const UTF32LE_BOM: &[u8] = b"\xFF\xFE\x00\x00";

/// How many bytes `Utf16Decoder` reads from the inner reader at a time.
const CHUNK_BYTES: usize = 64 * 1024;

/// The byte order of UTF-16.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endian {
    Little,
    Big,
}

/// The byte order given by a UTF-16 BOM at the start of `head`.
///
/// `FF FE 00 00` is the UTF-32LE BOM, which is not supported: it is not
/// taken for UTF-16, so the input, which contains NULs, is printed as binary.
/// A UTF-16LE input starting with U+0000 is treated the same way.
pub fn utf16_bom_endian(head: &[u8]) -> Option<Endian> {
    if head.starts_with(UTF32LE_BOM) {
        None
    } else if head.starts_with(b"\xFF\xFE") {
        Some(Endian::Little)
    } else if head.starts_with(b"\xFE\xFF") {
        Some(Endian::Big)
    } else {
        None
    }
}

/// True when `bytes` is valid UTF-8, allowing a character cut off at the end
/// (as happens at a buffer boundary).
pub fn is_utf8_prefix(bytes: &[u8]) -> bool {
    match std::str::from_utf8(bytes) {
        Ok(_) => true,
        Err(e) => e.error_len().is_none(),
    }
}

/// Decodes UTF-16 from `inner` (with the BOM already skipped) into UTF-8.
/// Unpaired surrogates and a trailing odd byte become U+FFFD.
pub struct Utf16Decoder<R> {
    inner: R,
    endian: Endian,
    /// Bytes read but not decoded yet: an odd byte or a high surrogate.
    raw: Vec<u8>,
    /// Decoded UTF-8 not returned yet, from `pos` on.
    out: Vec<u8>,
    pos: usize,
}

impl<R: Read> Utf16Decoder<R> {
    pub fn new(inner: R, endian: Endian) -> Self {
        Self {
            inner,
            endian,
            raw: Vec::new(),
            out: Vec::new(),
            pos: 0,
        }
    }

    fn decode(&mut self, eof: bool) {
        let (pairs, _) = self.raw.as_chunks::<2>();
        let mut units: Vec<u16> = pairs
            .iter()
            .map(|&pair| match self.endian {
                Endian::Little => u16::from_le_bytes(pair),
                Endian::Big => u16::from_be_bytes(pair),
            })
            .collect();
        // A high surrogate at the end may be paired by the next chunk.
        if !eof && units.last().is_some_and(|u| (0xD800..0xDC00).contains(u)) {
            units.pop();
        }
        let mut utf8 = [0; 4];
        for c in char::decode_utf16(units.iter().copied()) {
            let c = c.unwrap_or(char::REPLACEMENT_CHARACTER);
            self.out
                .extend_from_slice(c.encode_utf8(&mut utf8).as_bytes());
        }
        self.raw.drain(..units.len() * 2);
        if eof && !self.raw.is_empty() {
            self.out.extend_from_slice("\u{FFFD}".as_bytes());
            self.raw.clear();
        }
    }
}

impl<R: Read> Read for Utf16Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.pos == self.out.len() {
            self.out.clear();
            self.pos = 0;
            let start = self.raw.len();
            self.raw.resize(start + CHUNK_BYTES, 0);
            let n = match self.inner.read(&mut self.raw[start..]) {
                Ok(n) => n,
                Err(e) => {
                    self.raw.truncate(start);
                    return Err(e);
                }
            };
            self.raw.truncate(start + n);
            if n == 0 && self.raw.is_empty() {
                return Ok(0);
            }
            self.decode(n == 0);
        }
        let n = buf.len().min(self.out.len() - self.pos);
        buf[..n].copy_from_slice(&self.out[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use proptest::{collection::vec, prelude::*};

    use super::*;
    use crate::test_support::{Chunked, chunk_sizes, utf16, utf16_units};

    fn decode(input: impl Read, endian: Endian) -> String {
        let mut out = String::new();
        Utf16Decoder::new(input, endian)
            .read_to_string(&mut out)
            .unwrap();
        out
    }

    const TEXT: &str = "fn main() {} // 😀 日本語\n";

    #[test]
    fn decodes_whole_chunks() {
        for endian in [Endian::Little, Endian::Big] {
            assert_eq!(decode(&utf16(TEXT, endian)[..], endian), TEXT);
        }
    }

    #[test]
    fn decodes_units_and_surrogate_pairs_split_across_reads() {
        for endian in [Endian::Little, Endian::Big] {
            let bytes = utf16(TEXT, endian);
            assert_eq!(decode(Chunked::one_byte(&bytes), endian), TEXT);
        }
    }

    #[test]
    fn replaces_a_trailing_high_surrogate() {
        let mut bytes = utf16("a", Endian::Little);
        bytes.extend_from_slice(&0xD83Du16.to_le_bytes());
        assert_eq!(
            decode(Chunked::one_byte(&bytes), Endian::Little),
            "a\u{FFFD}"
        );
    }

    #[test]
    fn replaces_a_trailing_odd_byte() {
        let mut bytes = utf16("a", Endian::Little);
        bytes.push(b'b');
        assert_eq!(
            decode(Chunked::one_byte(&bytes), Endian::Little),
            "a\u{FFFD}"
        );
    }

    #[test]
    fn replaces_an_unpaired_low_surrogate() {
        let mut bytes = 0xDE00u16.to_le_bytes().to_vec();
        bytes.extend(utf16("a", Endian::Little));
        assert_eq!(decode(&bytes[..], Endian::Little), "\u{FFFD}a");
    }

    #[test]
    fn accepts_utf8_cut_off_at_the_end() {
        for (bytes, expected) in [
            (&b""[..], true),
            (b"abc", true),
            ("日".as_bytes(), true),
            (&"日".as_bytes()[..1], true),
            (&"日".as_bytes()[..2], true),
            (&"a😀".as_bytes()[..4], true),
            (b"\xff", false),
            // Cut off, but not at the end.
            (&[&"日".as_bytes()[..2], b"a"].concat(), false),
            // A lead byte that no character starts with is invalid, not cut off.
            (b"a\xf8", false),
        ] {
            assert_eq!(is_utf8_prefix(bytes), expected, "{bytes:?}");
        }
    }

    #[test]
    fn reads_the_utf16_bom() {
        for (head, expected) in [
            (&b"\xFF\xFE"[..], Some(Endian::Little)),
            (b"\xFF\xFEa\x00", Some(Endian::Little)),
            (b"\xFE\xFF", Some(Endian::Big)),
            (b"\xFE\xFF\x00a", Some(Endian::Big)),
            // Too short to tell yet, so taken for UTF-16LE.
            (b"\xFF\xFE\x00", Some(Endian::Little)),
            (b"\xFF\xFE\x00\x00", None),
            (b"\xFF\xFE\x00\x00a\x00\x00\x00", None),
            (b"\x00\x00\xFE\xFF", None),
            (b"\xFF", None),
            (b"\xFE", None),
            (b"", None),
            (UTF8_BOM, None),
            (b"\xFE\xFE", None),
        ] {
            assert_eq!(utf16_bom_endian(head), expected, "{head:?}");
        }
    }

    /// A read error, whenever it comes, loses nothing: reading again goes
    /// on with the odd byte or the high surrogate left from the reads
    /// before it.
    #[test]
    fn continues_after_a_read_error() {
        let mut bytes = utf16("a😀b", Endian::Little);
        bytes.push(b'c');
        let expected = "a😀b\u{FFFD}";
        // The last read is the one at the end of the input.
        for call in 0..=bytes.len() {
            for kind in [io::ErrorKind::Interrupted, io::ErrorKind::Other] {
                let input = Chunked::one_byte(&bytes).fail_at(call, kind);
                let mut decoder = Utf16Decoder::new(input, Endian::Little);
                let mut out = Vec::new();
                let mut errors = 0;
                let mut buf = [0; 64];
                loop {
                    match decoder.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => out.extend_from_slice(&buf[..n]),
                        Err(e) => {
                            assert_eq!(e.kind(), kind, "read {call}");
                            errors += 1;
                        }
                    }
                }
                assert_eq!(errors, 1, "{kind:?} at read {call}");
                assert_eq!(
                    String::from_utf8(out).unwrap(),
                    expected,
                    "{kind:?} at read {call}"
                );
            }
        }
    }

    #[test]
    fn decodes_nothing_from_empty_input() {
        assert_eq!(decode(&b""[..], Endian::Little), "");
    }

    /// UTF-16 code units weighted toward the surrogates, so that pairs,
    /// unpaired ones and pairs in the wrong order all come up.
    fn code_unit() -> impl Strategy<Value = u16> {
        prop_oneof![
            2 => 0xD800..=0xDBFFu16,
            2 => 0xDC00..=0xDFFFu16,
            1 => 0x0000..=0x007Fu16,
            1 => any::<u16>(),
        ]
    }

    proptest! {
        #[test]
        fn decodes_like_from_utf16_lossy_whatever_the_chunks(
            input in vec(code_unit(), 0..64),
            big in any::<bool>(),
            odd_byte in proptest::option::of(any::<u8>()),
            sizes in chunk_sizes(),
        ) {
            let endian = if big { Endian::Big } else { Endian::Little };
            let mut bytes = utf16_units(input.iter().copied(), endian);
            let mut expected = String::from_utf16_lossy(&input);
            if let Some(b) = odd_byte {
                bytes.push(b);
                expected.push(char::REPLACEMENT_CHARACTER);
            }
            prop_assert_eq!(decode(Chunked::new(&bytes, sizes), endian), expected);
        }
    }
}
