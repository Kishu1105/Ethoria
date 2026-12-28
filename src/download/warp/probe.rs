//! Finite range checks adapted 2026-12-27. See ACKNOWLEDGMENTS.md.
//! The transport must report framing errors even after the final data frame.
use super::super::{Validator, compatible, decimal, one};
use super::{MAX_LENGTH, MIN_WARP, Span};
use reqwest::{
    StatusCode, Url,
    header::{self, HeaderMap, HeaderValue},
};

const FIRST_BYTE: Span = Span { start: 0, end: 1 };

/// Only a fresh probe can return NormalFallback. A pinned request cannot
/// authorize discarding earlier work, even for a server that ignores Range.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Failure {
    NormalFallback,
    RetryOrCooldown,
    ResourceChanged,
    RecoveryRequired,
    Permanent,
}

/// Keep the exact effective target, including query, and opaque tag bytes.
/// No Debug implementation that could print a signed URL or validator.
pub(super) struct Identity {
    pub(super) url: Url,
    pub(super) tag: HeaderValue,
    pub(super) total: u64,
}

#[derive(Clone, Copy)]
pub(super) enum Request<'a> {
    Probe,
    Pinned(&'a Identity, Span),
}

impl Request<'_> {
    fn span(self) -> Span {
        match self {
            Self::Probe => FIRST_BYTE,
            Self::Pinned(_, span) => span,
        }
    }

    pub(super) fn headers(self) -> HeaderMap {
        let span = self.span();
        let mut headers = HeaderMap::new();
        headers.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("identity"),
        );
        headers.insert(
            header::RANGE,
            HeaderValue::from_str(&format!("bytes={}-{}", span.start, span.end - 1))
                .expect("decimal byte offsets"),
        );
        if let Self::Pinned(identity, _) = self {
            headers.insert(header::IF_MATCH, identity.tag.clone());
        }
        headers
    }

    fn unsafe_response(self) -> Failure {
        match self {
            Self::Probe => Failure::NormalFallback,
            Self::Pinned(..) => Failure::RecoveryRequired,
        }
    }

    /// Caller retains all Retry-After fields for the shared host backoff.
    fn validate(
        self,
        url: &Url,
        status: StatusCode,
        h: &HeaderMap,
    ) -> Result<(u64, HeaderValue), Failure> {
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(Failure::Permanent);
        }
        if let Self::Pinned(pin, _) = self
            && url != &pin.url
        {
            return Err(Failure::ResourceChanged);
        }
        match status.as_u16() {
            206 => {}
            408 | 425 | 429 | 500 | 502 | 503 | 504 => return Err(Failure::RetryOrCooldown),
            412 => return Err(Failure::ResourceChanged),
            200 | 416 => return Err(self.unsafe_response()),
            _ => return Err(Failure::Permanent),
        }

        let invalid = || self.unsafe_response();
        let expected = self.span();
        let (actual, total) = content_range(h).ok_or_else(invalid)?;
        let Some(Validator::Tag(tag)) = Validator::read(h) else {
            return Err(invalid());
        };
        if let Self::Pinned(pin, _) = self
            && (pin.total != total || pin.tag != tag)
        {
            return Err(Failure::ResourceChanged);
        }
        if actual != expected || !compatible(h) || !unambiguous(h, actual.len()) {
            return Err(invalid());
        }
        Ok((total, tag))
    }
}

// Adapted from the finite response checks in http_resume.rs. Keep unsigned
// decimal parsing, require a known denominator and convert inclusive end once.
fn content_range(headers: &HeaderMap) -> Option<(Span, u64)> {
    let raw = one(headers, header::CONTENT_RANGE)?.to_str().ok()?;
    let (unit, remainder) = raw.split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (interval, total) = remainder.split_once('/')?;
    let (start, end) = interval.split_once('-')?;
    let span = Span::new(decimal(start)?, decimal(end)?.checked_add(1)?)?;
    let total = decimal(total)?;
    (span.end <= total && total <= MAX_LENGTH).then_some((span, total))
}

fn unambiguous(h: &HeaderMap, expected: u64) -> bool {
    if h.get_all(header::CONTENT_ENCODING).iter().count() > 1 {
        return false;
    }
    if h.contains_key(header::CONTENT_TYPE) {
        let Some(kind) = one(h, header::CONTENT_TYPE).and_then(|v| v.to_str().ok()) else {
            return false;
        };
        let media = kind.split(';').next().unwrap_or_default().trim();
        let Some((top, sub)) = media.split_once('/') else {
            return false;
        };
        if top.is_empty()
            || sub.is_empty()
            || top.trim().eq_ignore_ascii_case("multipart")
            || kind.contains(',')
            || media.contains([' ', '\t'])
            || sub.contains('/')
        {
            return false;
        }
    }
    if h.contains_key(header::TRANSFER_ENCODING) {
        return !h.contains_key(header::CONTENT_LENGTH)
            && one(h, header::TRANSFER_ENCODING)
                .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"chunked"));
    }
    !h.contains_key(header::CONTENT_LENGTH)
        || one(h, header::CONTENT_LENGTH).and_then(|v| decimal(v.to_str().ok()?)) == Some(expected)
}

pub(super) struct Probe {
    identity: Identity,
    body: Body,
}

impl Probe {
    pub(super) fn accept(url: &Url, status: StatusCode, h: &HeaderMap) -> Result<Self, Failure> {
        let (total, tag) = Request::Probe.validate(url, status, h)?;
        Ok(Self {
            identity: Identity {
                url: url.clone(),
                tag,
                total,
            },
            body: Body::new(FIRST_BYTE),
        })
    }

    pub(super) fn receive(&mut self, length: u64) -> Result<(), Failure> {
        self.body
            .receive(length)
            .map_err(|_| Failure::NormalFallback)
    }

    /// A successful result is the eligibility proof. No bytes from this
    /// discovery request become verified file coverage.
    pub(super) fn finish(self, clean_eof: bool) -> Result<Identity, Failure> {
        if self.identity.total < MIN_WARP || self.body.finish(clean_eof).is_err() {
            return Err(Failure::NormalFallback);
        }
        Ok(self.identity)
    }
}

/// Tracks actual framed bytes independently of a claimed Content-Length.
pub(super) struct Body {
    end: u64,
    next: u64,
    failed: bool,
}

impl Body {
    pub(super) fn new(span: Span) -> Self {
        Self {
            next: span.start,
            end: span.end,
            failed: false,
        }
    }

    pub(super) fn accept(
        pin: &Identity,
        span: Span,
        url: &Url,
        status: StatusCode,
        h: &HeaderMap,
    ) -> Result<Self, Failure> {
        Request::Pinned(pin, span).validate(url, status, h)?;
        Ok(Self::new(span))
    }

    pub(super) fn next(&self) -> u64 {
        self.next
    }

    pub(super) fn receive(&mut self, length: u64) -> Result<(), Failure> {
        if self.failed || length > self.end - self.next {
            self.failed = true;
            return Err(Failure::RecoveryRequired);
        }
        self.next += length;
        Ok(())
    }

    pub(super) fn finish(self, clean_eof: bool) -> Result<(), Failure> {
        if !clean_eof || self.failed || self.next != self.end {
            return Err(Failure::RecoveryRequired);
        }
        Ok(())
    }
}
