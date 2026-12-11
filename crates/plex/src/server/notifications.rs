use futures::{Stream, StreamExt};
use reqwest::Method;
use serde_json::Value;

use super::PlexServer;
use crate::client::Params;
use crate::error::{Error, Result};

/// A server-sent event from `/:/eventsource/notifications`.
#[derive(Debug, Clone, PartialEq)]
pub struct Notification {
    /// `playing`, `activity`, `timeline`, `transcodeSession.update`, `status`, ...
    pub event: String,
    pub data: Value,
}

impl PlexServer {
    /// Live server notifications (playback state, scans, activities, library changes).
    /// `filters` limits the event types; empty means all.
    pub async fn notifications(&self, filters: &[&str]) -> Result<impl Stream<Item = Result<Notification>> + use<>> {
        let p = if filters.is_empty() { Params::new() } else { Params::new().set("filters", filters.join(",")) };
        let rb = self
            .http
            .client
            .request(Method::GET, self.url("/:/eventsource/notifications")?)
            .query(&p.0)
            .header("X-Plex-Token", &self.token)
            .header("Accept", "text/event-stream")
            .timeout(std::time::Duration::from_secs(60 * 60 * 24 * 365));
        let resp = self.http.send(rb).await?;
        let bytes = resp.bytes_stream();

        struct State<S> {
            inner: S,
            parser: SseParser,
        }
        let state = State { inner: Box::pin(bytes), parser: SseParser::default() };

        Ok(futures::stream::unfold(state, |mut st| async move {
            loop {
                match st.parser.next_event() {
                    Ok(Some(n)) => return Some((Ok(n), st)),
                    Ok(None) => {}
                    Err(e) => return Some((Err(e), st)),
                }
                match st.inner.next().await {
                    Some(Ok(chunk)) => st.parser.push(&chunk),
                    Some(Err(e)) => return Some((Err(Error::Http(e)), st)),
                    None => return None,
                }
            }
        }))
    }
}

/// The longest line or event the stream may hold before it is treated as broken.
const MAX_BUFFER: usize = 4 * 1024 * 1024;

/// Parses `text/event-stream` bytes. Bytes are buffered until a whole line has arrived, so a
/// character split across two network chunks is decoded intact.
#[derive(Default)]
struct SseParser {
    buf: Vec<u8>,
    event: String,
    data: String,
}

impl SseParser {
    fn push(&mut self, chunk: &[u8]) {
        self.buf.extend_from_slice(chunk);
    }

    /// The next complete event, if the buffered bytes hold one.
    fn next_event(&mut self) -> Result<Option<Notification>> {
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                if self.data.is_empty() {
                    self.event.clear();
                    continue;
                }
                let data = std::mem::take(&mut self.data);
                let event = std::mem::take(&mut self.event);
                let data = serde_json::from_str(&data).unwrap_or(Value::String(data));
                let event = if event.is_empty() { "message".to_string() } else { event };
                return Ok(Some(Notification { event, data }));
            }
            if let Some(v) = line.strip_prefix("event:") {
                self.event = v.trim().to_string();
            } else if let Some(v) = line.strip_prefix("data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(v.trim_start());
            }
        }
        if self.buf.len() + self.data.len() > MAX_BUFFER {
            self.buf.clear();
            self.data.clear();
            self.event.clear();
            return Err(Error::Other("server notification stream sent an oversized event".into()));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn multibyte_characters_split_across_chunks_survive() {
        let mut p = SseParser::default();
        let text = "event: timeline\ndata: {\"title\":\"Amélie\"}\n\n".as_bytes();
        let split = text.iter().position(|&b| b == 0xc3).unwrap() + 1;
        p.push(&text[..split]);
        assert_eq!(p.next_event().unwrap(), None);
        p.push(&text[split..]);
        assert_eq!(
            p.next_event().unwrap(),
            Some(Notification { event: "timeline".into(), data: json!({"title": "Amélie"}) })
        );
        assert_eq!(p.next_event().unwrap(), None);
    }

    #[test]
    fn joins_data_lines_and_defaults_the_event_name() {
        let mut p = SseParser::default();
        p.push(b"data: one\r\ndata: two\r\n\r\n: comment\n\n");
        assert_eq!(p.next_event().unwrap(), Some(Notification { event: "message".into(), data: json!("one\ntwo") }));
        assert_eq!(p.next_event().unwrap(), None);
    }

    #[test]
    fn an_endless_line_is_an_error_not_unbounded_memory() {
        let mut p = SseParser::default();
        p.push(&vec![b'x'; MAX_BUFFER + 1]);
        assert!(p.next_event().is_err());
        assert!(p.buf.is_empty());
    }
}
