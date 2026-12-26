//! Synthetic protocol fixtures. No client or server is constructed.
use super::{
    MAX_LENGTH, MIN_WARP, Span,
    probe::{Body, Failure, Identity, Probe, Request},
};
use reqwest::{
    StatusCode, Url,
    header::{self, HeaderMap, HeaderValue},
};

pub(super) const PARTIAL: StatusCode = StatusCode::PARTIAL_CONTENT;
pub(super) const BYTE: Span = Span { start: 0, end: 1 };

pub(super) fn target() -> Url {
    Url::parse("https://example.invalid/file?version=1").unwrap()
}

pub(super) fn pin(total: u64) -> Identity {
    Identity {
        url: target(),
        tag: HeaderValue::from_static("\"v1\""),
        total,
    }
}

pub(super) fn response(span: Span, total: u64) -> HeaderMap {
    let mut h = HeaderMap::new();
    let range = format!("bytes {}-{}/{}", span.start, span.end - 1, total);
    h.insert(header::CONTENT_RANGE, range.parse().unwrap());
    h.insert(header::ETAG, HeaderValue::from_static("\"v1\""));
    h.insert(header::CONTENT_LENGTH, span.len().into());
    h
}

fn probe(total: u64) -> Probe {
    Probe::accept(&target(), PARTIAL, &response(BYTE, total)).unwrap()
}

#[test]
fn checked_intervals_and_signed_limit() {
    assert_eq!(Span::new(0, 0), None);
    assert_eq!(Span::new(3, 2), None);
    assert_eq!(Span::from_len(7, 0), None);
    assert_eq!(Span::from_len(u64::MAX, 1), None);
    assert_eq!(Span::from_len(MAX_LENGTH, 1), None);
    assert_eq!(Span::new(0, MAX_LENGTH).unwrap().len(), MAX_LENGTH);
    let last = Span::from_len(MAX_LENGTH - 1, 1).unwrap();
    let h = response(last, MAX_LENGTH);
    let mut body = Body::accept(&pin(MAX_LENGTH), last, &target(), PARTIAL, &h).unwrap();
    body.receive(1).unwrap();
    body.finish(true).unwrap();
}

#[test]
fn discovery_and_conditional_requests() {
    let initial = Request::Probe.headers();
    assert_eq!(initial[header::RANGE], "bytes=0-0");
    assert_eq!(initial[header::ACCEPT_ENCODING], "identity");
    assert!(!initial.contains_key(header::IF_MATCH));
    let span = Span::from_len(1 << 32, 9).unwrap();
    let mut h = response(BYTE, span.end);
    let opaque = HeaderValue::from_bytes(b"\"\x80opaque\"").unwrap();
    h.insert(header::ETAG, opaque.clone());
    let mut discovery = Probe::accept(&target(), PARTIAL, &h).unwrap();
    discovery.receive(1).unwrap();
    let resource = discovery.finish(true).unwrap();
    let next = Request::Pinned(&resource, span).headers();
    assert_eq!(next[header::RANGE], "bytes=4294967296-4294967304");
    assert_eq!(next[header::ACCEPT_ENCODING], "identity");
    assert_eq!(next[header::IF_MATCH], opaque);
    assert!(!next.contains_key(header::IF_RANGE));
}

#[test]
fn eligibility_threshold_and_exact_probe_body() {
    for total in [1, MIN_WARP - 1, MIN_WARP, MIN_WARP + 1, MAX_LENGTH] {
        let mut p = probe(total);
        p.receive(1).unwrap();
        assert_eq!(p.finish(true).is_ok(), total >= MIN_WARP);
    }
    assert!(probe(MIN_WARP).finish(true).is_err());
    let mut p = probe(MIN_WARP);
    p.receive(1).unwrap();
    assert!(p.receive(1).is_err());
    assert!(p.finish(true).is_err());
    let mut p = probe(MIN_WARP);
    p.receive(1).unwrap();
    assert!(p.finish(false).is_err());
}

#[test]
fn invalid_boundaries_units_and_denominators() {
    let mut h = response(BYTE, MIN_WARP);
    for bad in [
        "bytes 0-0/0",
        "bytes 0-0/*",
        "bytes */33554432",
        "items 0-0/33554432",
        "bytes 1-1/33554432",
        "bytes 0-1/33554432",
        "bytes +0-0/33554432",
        "bytes 0--1/33554432",
        "bytes 0-0/9223372036854775808",
        "bytes 0-18446744073709551615/33554432",
        "bytes 0-0/18446744073709551616",
        "bytes  0-0/33554432",
        "bytes 0-0/33554432, bytes 0-0/33554432",
        "bytes 0-0/33554432 ",
        "bytes 0-0/+33554432",
    ] {
        h.insert(header::CONTENT_RANGE, bad.parse().unwrap());
        assert!(Probe::accept(&target(), PARTIAL, &h).is_err(), "{bad}");
    }
    h.remove(header::CONTENT_RANGE);
    assert!(Probe::accept(&target(), PARTIAL, &h).is_err());
}

#[test]
fn rejects_conflicting_or_repeated_headers() {
    for (key, value) in [
        (header::ETAG, "\"v1\""),
        (header::ETAG, "\"other\""),
        (header::CONTENT_LENGTH, "1"),
        (header::CONTENT_LENGTH, "2"),
        (header::CONTENT_RANGE, "bytes 0-0/33554432"),
        (header::CONTENT_RANGE, "bytes 1-1/33554432"),
        (header::CONTENT_ENCODING, "identity"),
        (header::CONTENT_ENCODING, "gzip"),
        (header::CONTENT_TYPE, "multipart/byteranges"),
    ] {
        let mut h = response(BYTE, MIN_WARP);
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        );
        h.insert(
            header::CONTENT_ENCODING,
            HeaderValue::from_static("identity"),
        );
        h.append(key, value.parse().unwrap());
        assert!(Probe::accept(&target(), PARTIAL, &h).is_err());
    }
}

#[test]
fn no_weak_validator_or_date_fallback() {
    let mut h = response(BYTE, MIN_WARP);
    h.remove(header::ETAG);
    h.insert(
        header::LAST_MODIFIED,
        HeaderValue::from_static("Thu, 01 Jan 1970 00:00:00 GMT"),
    );
    h.insert(
        header::DATE,
        HeaderValue::from_static("Thu, 01 Jan 1970 00:02:00 GMT"),
    );
    assert!(Probe::accept(&target(), PARTIAL, &h).is_err());
    for tag in ["W/\"v1\"", "unquoted", "\"x y\"", "\"a\", \"b\"", "\""] {
        h.insert(header::ETAG, tag.parse().unwrap());
        assert!(Probe::accept(&target(), PARTIAL, &h).is_err());
    }
}

#[test]
fn malformed_length_encoding_and_multipart_are_rejected() {
    for (key, bad) in [
        (header::CONTENT_LENGTH, "0"),
        (header::CONTENT_LENGTH, "2"),
        (header::CONTENT_LENGTH, "1,1"),
        (header::CONTENT_LENGTH, "+1"),
        (header::CONTENT_LENGTH, "18446744073709551616"),
        (header::TRANSFER_ENCODING, "chunked"),
        (header::CONTENT_ENCODING, "gzip"),
        (header::CONTENT_ENCODING, "identity, br"),
        (header::CONTENT_TYPE, "MuLTiPart/byteranges; boundary=X"),
        (header::CONTENT_TYPE, "multipart /mixed"),
        (
            header::CONTENT_TYPE,
            "text/plain; charset=utf-8, multipart/byteranges",
        ),
        (header::CONTENT_TYPE, "text/plain,multipart/mixed"),
    ] {
        let mut h = response(BYTE, MIN_WARP);
        h.insert(key, bad.parse().unwrap());
        assert!(Probe::accept(&target(), PARTIAL, &h).is_err());
    }
}

#[test]
fn absent_length_still_requires_clean_exact_eof() {
    let mut h = response(BYTE, MIN_WARP);
    h.remove(header::CONTENT_LENGTH);
    h.insert(
        header::CONTENT_ENCODING,
        HeaderValue::from_static("IDENTITY"),
    );
    h.insert(
        header::CONTENT_RANGE,
        HeaderValue::from_static("Bytes 0-0/33554432"),
    );
    for chunked in [false, true] {
        if chunked {
            h.insert(
                header::TRANSFER_ENCODING,
                HeaderValue::from_static("chunked"),
            );
        }
        let url = Url::parse("http://example.invalid/file").unwrap();
        let mut p = Probe::accept(&url, PARTIAL, &h).unwrap();
        p.receive(1).unwrap();
        assert_eq!(p.finish(true).unwrap().url, url);
        assert!(
            Probe::accept(&url, PARTIAL, &h)
                .unwrap()
                .finish(true)
                .is_err()
        );
    }
    h.insert(header::TRANSFER_ENCODING, HeaderValue::from_static("gzip"));
    assert!(Probe::accept(&target(), PARTIAL, &h).is_err());
}

#[test]
fn resource_key_includes_target_query_validator_and_total() {
    let resource = pin(MIN_WARP);
    let span = Span::new(9, 15).unwrap();
    let h = response(span, resource.total);
    for changed in [
        "https://example.invalid/file?version=2",
        "https://example.invalid/other?version=1",
        "http://example.invalid/file?version=1",
        "https://cdn.invalid/file?version=1",
    ] {
        let url = Url::parse(changed).unwrap();
        assert_eq!(
            Body::accept(&resource, span, &url, PARTIAL, &h).err(),
            Some(Failure::ResourceChanged)
        );
    }
    for denied in ["file:///example", "https://user@example.invalid/a"] {
        let url = Url::parse(denied).unwrap();
        assert_eq!(
            Probe::accept(&url, PARTIAL, &h).err(),
            Some(Failure::Permanent)
        );
    }
    let check =
        |headers: &HeaderMap| Body::accept(&resource, span, &target(), PARTIAL, headers).err();
    assert_eq!(
        check(&response(span, resource.total + 1)),
        Some(Failure::ResourceChanged)
    );
    let mut h = h;
    h.insert(header::ETAG, HeaderValue::from_static("\"v2\""));
    assert_eq!(check(&h), Some(Failure::ResourceChanged));
    h.remove(header::ETAG);
    assert_eq!(check(&h), Some(Failure::RecoveryRequired));
}

#[test]
fn pinned_malformed_ranges_cannot_authorize_normal_restart() {
    let span = Span::new(40, 50).unwrap();
    let resource = pin(MIN_WARP);
    for bad in [
        "bytes 39-48/33554432",
        "bytes 40-50/33554432",
        "bytes 40-39/33554432",
        "bytes 40-49/*",
        "bytes 40-33554431/33554432",
    ] {
        let mut h = response(span, resource.total);
        h.insert(header::CONTENT_RANGE, bad.parse().unwrap());
        assert_eq!(
            Body::accept(&resource, span, &target(), PARTIAL, &h).err(),
            Some(Failure::RecoveryRequired)
        );
    }
}

#[test]
fn status_policy_distinguishes_fresh_from_pinned() {
    use Failure::*;
    let resource = pin(MIN_WARP);
    let mut h = response(BYTE, resource.total);
    h.insert(header::RETRY_AFTER, HeaderValue::from_static("120"));
    for (codes, fresh, pinned) in [
        (&[200, 416][..], NormalFallback, RecoveryRequired),
        (
            &[408, 425, 429, 500, 502, 503, 504],
            RetryOrCooldown,
            RetryOrCooldown,
        ),
        (&[412], ResourceChanged, ResourceChanged),
        (&[204, 301, 401, 403, 404, 410, 501], Permanent, Permanent),
    ] {
        for &code in codes {
            let status = StatusCode::from_u16(code).unwrap();
            assert_eq!(
                Probe::accept(&target(), status, &h).err().as_ref(),
                Some(&fresh)
            );
            assert_eq!(
                Body::accept(&resource, BYTE, &target(), status, &h)
                    .err()
                    .as_ref(),
                Some(&pinned)
            );
        }
    }
    assert_eq!(h[header::RETRY_AFTER], "120");
}
