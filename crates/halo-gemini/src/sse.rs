//! Server-sent events decoder: bytes in, complete `data:` payloads out. Chunks may split anywhere.

#[derive(Debug, Default)]
pub struct SseDecoder {
    buffer: Vec<u8>,
    data: String,
}

impl SseDecoder {
    /// Feeds raw bytes and returns every event they complete.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<String> {
        self.buffer.extend_from_slice(bytes);
        let mut events = Vec::new();
        while let Some(end) = self.buffer.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=end).collect();
            self.line(&line[..line.len() - 1], &mut events);
        }
        events
    }

    /// Call when the stream ends: returns the last event if it was not followed by a blank line.
    pub fn finish(&mut self) -> Option<String> {
        let mut events = Vec::new();
        if !self.buffer.is_empty() {
            let rest = std::mem::take(&mut self.buffer);
            self.line(&rest, &mut events);
        }
        self.line(b"", &mut events);
        events.pop()
    }

    fn line(&mut self, line: &[u8], events: &mut Vec<String>) {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            if !self.data.is_empty() {
                events.push(std::mem::take(&mut self.data));
            }
            return;
        }
        // Only `data:` matters here; `event:`, `id:`, `retry:` and `:` comments are ignored.
        if let Some(value) = line.strip_prefix(b"data:") {
            let value = value.strip_prefix(b" ").unwrap_or(value);
            if !self.data.is_empty() {
                self.data.push('\n');
            }
            self.data.push_str(&String::from_utf8_lossy(value));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_split_across_chunks() {
        let mut d = SseDecoder::default();
        assert!(d.feed(b"data: {\"a\":").is_empty());
        assert_eq!(d.feed(b"1}\r\n\r\ndata: {\"b\":2}\n"), vec!["{\"a\":1}"]);
        assert_eq!(d.feed(b"\n"), vec!["{\"b\":2}"]);
        assert_eq!(d.finish(), None);
    }

    #[test]
    fn multi_line_data_comments_and_utf8() {
        let mut d = SseDecoder::default();
        let text = ": keep-alive\nevent: message\ndata: olá\ndata: mundo\n\n";
        // Split inside the two-byte "á" to make sure nothing breaks.
        let bytes = text.as_bytes();
        let cut = text.find('á').unwrap() + 1;
        let mut events = d.feed(&bytes[..cut]);
        events.extend(d.feed(&bytes[cut..]));
        assert_eq!(events, vec!["olá\nmundo"]);
    }

    #[test]
    fn last_event_without_blank_line() {
        let mut d = SseDecoder::default();
        assert!(d.feed(b"data: {\"done\":true}").is_empty());
        assert_eq!(d.finish().as_deref(), Some("{\"done\":true}"));
    }
}
