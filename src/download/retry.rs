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
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub fn host(url: &reqwest::Url) -> &str {
    url.host_str().unwrap_or_default().trim_end_matches('.')
}
pub const PER_HOST: usize = 3;
struct Gate {
    permits: Arc<Semaphore>,
    until: AtomicU64,
}
#[derive(Default, Clone)]
pub struct Hosts(Arc<Mutex<HashMap<String, Arc<Gate>>>>);
impl Hosts {
    pub fn deadline(&self, hostname: &str) -> u64 {
        self.0
            .lock()
            .unwrap()
            .get(hostname)
            .map_or(0, |g| g.until.load(Ordering::Acquire))
    }
    fn gate(&self, url: &reqwest::Url) -> Arc<Gate> {
        let key = host(url);
        let mut map = self.0.lock().unwrap();
        if let Some(g) = map.get(key) {
            return g.clone();
        }
        let now = now_ms();
        map.retain(|_, g| Arc::strong_count(g) > 1 || g.until.load(Ordering::Relaxed) > now);
        let g = Arc::new(Gate {
            permits: Arc::new(Semaphore::new(PER_HOST)),
            until: AtomicU64::new(0),
        });
        map.insert(key.to_owned(), g.clone());
        g
    }
}
#[derive(Default)]
pub struct Backoff {
    report: Option<tokio::sync::watch::Sender<String>>,
    hosts: Hosts,
    lease: Option<(Arc<Gate>, OwnedSemaphorePermit)>,
    attempts: usize,
    transient: bool,
    pub until: u64,
}
impl Backoff {
    pub fn new(hosts: Hosts, report: tokio::sync::watch::Sender<String>) -> Self {
        Self {
            hosts,
            report: Some(report),
            ..Self::default()
        }
    }
    pub fn release(&mut self) {
        self.lease = None;
    }
    #[cfg(test)]
    pub(super) fn try_spare(&mut self, url: &reqwest::Url, primary_pending: bool) -> bool {
        let g = self.hosts.gate(url);
        // A speculative reader never queues ahead of another file. Leave
        // room for a waiting primary as well as one competing download.
        if g.permits.available_permits() < 2 + usize::from(primary_pending) {
            return false;
        }
        let Ok(permit) = g.permits.clone().try_acquire_owned() else {
            return false;
        };
        if g.until.load(Ordering::Acquire) > now_ms() {
            return false;
        }
        self.lease = Some((g, permit));
        true
    }

    // Release before following redirects, including cycles across saturated hosts.
    pub async fn enter(&mut self, url: &reqwest::Url) {
        self.release();
        if let Some(report) = &self.report {
            let target = host(url);
            report.send_if_modified(|current| {
                if current == target {
                    return false;
                }
                target.clone_into(current);
                true
            });
        }
        let g = self.hosts.gate(url);
        loop {
            let permit = g
                .permits
                .clone()
                .acquire_owned()
                .await
                .expect("host gate stays open");
            let remaining = g.until.load(Ordering::Acquire).saturating_sub(now_ms());
            if remaining == 0 {
                self.lease = Some((g, permit));
                return;
            }
            drop(permit);
            tokio::time::sleep(Duration::from_millis(remaining.min(60000))).await;
        }
    }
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
            if status == 429
                && let Some((gate, _)) = &self.lease
            {
                gate.until
                    .fetch_max(self.until.max(now_ms() + 1000), Ordering::Release);
            }
        }
    }
    #[cfg(test)]
    pub(super) fn diagnostic_retry(&self) -> Option<u64> {
        if !self.transient {
            return None;
        }
        if let Some((gate, _)) = &self.lease {
            gate.until.fetch_max(self.until, Ordering::Release);
        }
        Some(self.until)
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
