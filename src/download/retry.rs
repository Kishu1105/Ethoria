//! Retry only classified transport failures. One budget per user-started
//! attempt prevents a trickle of bytes from buying unlimited reconnects.
use reqwest::{Response, header};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const STEPS: [u64; 5] = [2, 5, 10, 20, 40];
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
fn retry_after(value: &str, now: u64) -> Option<u64> {
    let value = value.trim();
    if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
        return Some(
            now.saturating_add(
                value
                    .parse::<u64>()
                    .unwrap_or(u64::MAX)
                    .saturating_mul(1000),
            ),
        );
    }
    let date = httpdate::parse_http_date(value).ok()?;
    Some(
        date.duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64,
    )
}
#[derive(Default)]
pub struct Backoff {
    attempts: usize,
    transient: bool,
    pub until: u64,
}
impl Backoff {
    pub fn network(&mut self, e: &reqwest::Error) -> &'static str {
        let msg = super::client::network_error(e);
        self.transient = retryable(e, msg);
        msg
    }
    pub fn disconnected(&mut self) {
        self.transient = true;
    }
    pub fn response(&mut self, response: &Response) {
        let status = response.status().as_u16();
        if matches!(status, 408 | 425 | 429 | 500 | 502 | 503 | 504) {
            self.transient = true;
            self.until = response
                .headers()
                .get_all(header::RETRY_AFTER)
                .iter()
                .filter_map(|v| retry_after(v.to_str().ok()?, now_ms()))
                .max()
                .unwrap_or_default();
        }
    }
    pub fn exhausted(&self) -> bool {
        self.transient && self.attempts >= STEPS.len()
    }
    pub fn delay(&mut self) -> Option<Duration> {
        if !std::mem::take(&mut self.transient) {
            return None;
        }
        let seconds = *STEPS.get(self.attempts)?;
        self.attempts += 1;
        let jitter = ring::rand::generate::<[u8; 1]>(&ring::rand::SystemRandom::new())
            .map_or(0, |n| n.expose()[0] as u64);
        Some(Duration::from_millis(seconds * 1000 + jitter))
    }
}

// Protocol parsing failures (including contradictory length headers) must
// not be mistaken for a reset. Inspect causes locally without printing URLs.
fn retryable(e: &reqwest::Error, message: &str) -> bool {
    use std::{error::Error, io::ErrorKind};
    if message == super::client::TLS_ERROR || e.is_builder() || e.is_status() || e.is_redirect() {
        return false;
    }
    if e.is_timeout() || e.is_connect() {
        return true;
    }
    let mut source = e.source();
    while let Some(cause) = source {
        if let Some(io) = cause.downcast_ref::<std::io::Error>()
            && matches!(
                io.kind(),
                ErrorKind::UnexpectedEof
                    | ErrorKind::ConnectionAborted
                    | ErrorKind::ConnectionReset
                    | ErrorKind::NotConnected
                    | ErrorKind::BrokenPipe
                    | ErrorKind::TimedOut
                    | ErrorKind::NetworkDown
                    | ErrorKind::NetworkUnreachable
                    | ErrorKind::HostUnreachable
            )
        {
            return true;
        }
        let text = cause.to_string().to_ascii_lowercase();
        if [
            "unexpected eof",
            "incomplete message",
            "connection closed before message completed",
            "connection reset",
            "stream reset",
            "early eof",
            "end of file before message length reached",
        ]
        .iter()
        .any(|t| text.contains(t))
        {
            return true;
        }
        source = cause.source();
    }
    false
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_jitter_and_server_minimum() {
        let mut policy = Backoff::default();
        assert!(policy.delay().is_none());
        for base in STEPS {
            policy.disconnected();
            let delay = policy.delay().unwrap();
            assert!((base * 1000..=base * 1000 + 255).contains(&(delay.as_millis() as u64)));
        }
        policy.disconnected();
        assert!(policy.delay().is_none());
        assert_eq!(retry_after(" 90 ", 110), Some(90110));
        assert_eq!(retry_after("Thu, 01 Jan 1970 00:01:00 GMT", 1), Some(60000));
        assert_eq!(retry_after("bad", 0), None);
        assert_eq!(retry_after("18446744073709551616", 1), Some(u64::MAX));
    }
}
