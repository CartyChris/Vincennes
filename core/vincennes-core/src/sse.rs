//! Server-sent events, from bytes that may be cut anywhere.

/// Longer than any real event. Protects against a stream that never ends a line.
const MAX_PENDING: usize = 8 * 1024 * 1024;

#[derive(Default)]
pub struct Sse {
    line: Vec<u8>,
    data: Option<Vec<u8>>,
    after_cr: bool,
    started: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct TooLong;

impl Sse {
    /// Takes the next bytes and returns the data of every event they complete.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<String>, TooLong> {
        let mut out = Vec::new();
        for &b in bytes {
            // CRLF, CR and LF all end a line; the LF of a CRLF ends nothing new.
            if b == b'\n' && std::mem::take(&mut self.after_cr) {
                continue;
            }
            self.after_cr = b == b'\r';
            if b == b'\n' || b == b'\r' {
                self.end_line(&mut out);
            } else {
                self.line.push(b);
                if self.line.len() + self.data.as_ref().map_or(0, Vec::len) > MAX_PENDING {
                    return Err(TooLong);
                }
            }
        }
        Ok(out)
    }

    /// The last event when the stream closed without the final blank line.
    pub fn finish(&mut self) -> Option<String> {
        let mut out = Vec::new();
        self.end_line(&mut out);
        self.end_line(&mut out);
        out.pop()
    }

    fn end_line(&mut self, out: &mut Vec<String>) {
        let line = std::mem::take(&mut self.line);
        let mut line = line.as_slice();
        if !std::mem::replace(&mut self.started, true) {
            line = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line);
        }
        if line.is_empty() {
            out.extend(self.data.take().map(|d| String::from_utf8_lossy(&d).into_owned()));
        } else if let Some(value) = line.strip_prefix(b"data:") {
            let value = value.strip_prefix(b" ").unwrap_or(value);
            match &mut self.data {
                Some(data) => {
                    data.push(b'\n');
                    data.extend(value);
                }
                None => self.data = Some(value.to_vec()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const SAMPLE: &str =
        "\u{feff}: hello\r\ndata: {\"a\":\"é日本🎈\"}\r\n\r\nevent: x\rdata:two\rdata: lines\r\rid: 4\ndata: last\n\ndata: [DONE]\n\n";

    fn whole(bytes: &[u8]) -> Vec<String> {
        Sse::default().push(bytes).unwrap()
    }

    #[test]
    fn reads_every_line_ending() {
        assert_eq!(whole(SAMPLE.as_bytes()), ["{\"a\":\"é日本🎈\"}", "two\nlines", "last", "[DONE]"]);
    }

    #[test]
    fn every_split_gives_the_same_events() {
        let bytes = SAMPLE.as_bytes();
        let expected = whole(bytes);
        for at in 0..=bytes.len() {
            let mut sse = Sse::default();
            let mut events = sse.push(&bytes[..at]).unwrap();
            events.extend(sse.push(&bytes[at..]).unwrap());
            assert_eq!(events, expected, "split at {at}");
        }
        let mut sse = Sse::default();
        let events: Vec<String> = bytes.iter().flat_map(|b| sse.push(&[*b]).unwrap()).collect();
        assert_eq!(events, expected);
    }

    #[test]
    fn an_unfinished_event_is_kept_for_finish() {
        let mut sse = Sse::default();
        assert!(sse.push(b"data: tail").unwrap().is_empty());
        assert_eq!(sse.finish().as_deref(), Some("tail"));
        assert_eq!(sse.finish(), None);
    }

    #[test]
    fn endless_lines_are_refused() {
        let mut sse = Sse::default();
        assert_eq!(sse.push(&vec![b'x'; MAX_PENDING + 1]), Err(TooLong));
    }

    proptest! {
        #[test]
        fn never_panics_and_ignores_chunking(bytes in proptest::collection::vec(prop_oneof![Just(b'\n'), Just(b'\r'), Just(b'd'), any::<u8>()], 0..200), size in 1usize..9) {
            let mut sse = Sse::default();
            let mut events = Vec::new();
            for chunk in bytes.chunks(size) {
                events.extend(sse.push(chunk).unwrap());
            }
            prop_assert_eq!(events, whole(&bytes));
            sse.finish();
        }
    }
}
