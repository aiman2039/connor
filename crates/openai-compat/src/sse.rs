/// Incrementally splits an SSE byte stream into `data:` payloads, buffering
/// partial events across chunk boundaries.
///
/// `eventsource-stream` 0.2.3 is a `Stream` adapter whose parser only
/// dispatches an event after a blank line, and it drops a buffered event
/// when the source ends. That misses the terminal-EOF cases this decoder
/// has to accept, so framing stays here with an explicit [`SseDecoder::finish`].
/// Dispatching an unterminated event at clean EOF is compatibility behavior,
/// not a claim that standard SSE requires it.
#[derive(Default)]
pub struct SseDecoder {
    buffer: Vec<u8>,
}

impl SseDecoder {
    /// Feeds bytes and returns each complete `data:` payload (JSON text).
    /// An empty chunk is ordinary input and does not flush the buffer.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buffer.extend_from_slice(chunk);
        self.drain_complete()
    }

    /// Dispatches one trailing event left without a blank separator.
    ///
    /// Call once after a clean EOF. A second call returns no events.
    /// Malformed JSON is returned as text; this method does not repair it.
    #[must_use]
    pub fn finish(&mut self) -> Vec<String> {
        if self.buffer.is_empty() {
            return Vec::new();
        }
        let block = std::mem::take(&mut self.buffer);
        data_payloads(&block)
    }

    fn drain_complete(&mut self) -> Vec<String> {
        let mut events = Vec::new();
        while let Some((index, separator)) = event_boundary(&self.buffer) {
            let block: Vec<u8> = self.buffer.drain(..index).collect();
            self.buffer.drain(..separator);
            events.extend(data_payloads(&block));
        }
        events
    }
}

fn data_payloads(block: &[u8]) -> Vec<String> {
    let mut events = Vec::new();
    for line in block.split(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if let Some(payload) = line.strip_prefix(b"data:") {
            let payload = String::from_utf8_lossy(payload).trim().to_string();
            if !payload.is_empty() {
                events.push(payload);
            }
        }
    }
    events
}

/// Finds the next SSE event separator, tolerating `\r\n\r\n` and `\n\n`.
fn event_boundary(buffer: &[u8]) -> Option<(usize, usize)> {
    let mut index = 0;
    while index + 1 < buffer.len() {
        if buffer[index] == b'\r'
            && buffer[index + 1] == b'\n'
            && index + 3 < buffer.len()
            && buffer[index + 2] == b'\r'
            && buffer[index + 3] == b'\n'
        {
            return Some((index, 4));
        }
        if buffer[index] == b'\n' && buffer[index + 1] == b'\n' {
            return Some((index, 2));
        }
        index += 1;
    }
    None
}
