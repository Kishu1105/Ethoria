//! Only a validated, single, identity-encoded suffix may extend a partial file.
use super::{PauseReason, client::network_error};
use reqwest::{
    Client, Response, StatusCode, Url,
    header::{self, HeaderMap, HeaderName, HeaderValue},
};
use std::time::Duration;

const CHANGED: &str = "The remote file may have changed. Restart to download the new copy.";
const UNSAFE: &str = "The server did not confirm the remaining bytes. Restart is required.";
const NO_VALIDATOR: &str = "The server supplied no safe file identifier. Restart is required.";

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Remote {
    url: String,
    tag: Option<Vec<u8>>,
    modified: Option<Vec<u8>>,
    date: Option<Vec<u8>>,
}
pub struct Resource {
    date: Option<HeaderValue>,
    url: Url,
    validator: Option<Validator>,
    modified: Option<HeaderValue>,
}

enum Validator {
    Tag(HeaderValue),
    Modified(HeaderValue),
}

fn one(headers: &HeaderMap, key: HeaderName) -> Option<&HeaderValue> {
    let mut values = headers.get_all(key).iter();
    let first = values.next()?;
    values.next().is_none().then_some(first)
}

impl Validator {
    fn read(headers: &HeaderMap) -> Option<Self> {
        if headers.contains_key(header::ETAG) {
            let tag = one(headers, header::ETAG)?;
            // RFC 9110 §8.8.3. A weak, malformed or duplicate tag also rules out
            // the date fallback, which is permitted only in the absence of an ETag.
            let opaque = tag.as_bytes().strip_prefix(b"\"")?.strip_suffix(b"\"")?;
            return opaque
                .iter()
                .all(|&b| b == 0x21 || (0x23..=0x7e).contains(&b) || b >= 0x80)
                .then(|| Self::Tag(tag.clone()));
        }
        let modified = one(headers, header::LAST_MODIFIED)?;
        let date = one(headers, header::DATE)?;
        let m = httpdate::parse_http_date(modified.to_str().ok()?).ok()?;
        let d = httpdate::parse_http_date(date.to_str().ok()?).ok()?;
        // Use a conservative clock-skew margin when the clocks are unknown.
        (d.duration_since(m).ok()? >= Duration::from_secs(60))
            .then(|| Self::Modified(modified.clone()))
    }
    fn value(&self) -> &HeaderValue {
        match self {
            Self::Tag(v) | Self::Modified(v) => v,
        }
    }
    fn matches(&self, headers: &HeaderMap) -> bool {
        match self {
            Self::Tag(v) => one(headers, header::ETAG) == Some(v),
            Self::Modified(v) => {
                one(headers, header::LAST_MODIFIED) == Some(v)
                    && !headers.contains_key(header::ETAG)
            }
        }
    }
}

fn decimal(field: &str) -> Option<u64> {
    if !field.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    field.parse().ok()
}

fn end_of_file(value: &str, offset: u64, expected: Option<u64>) -> Option<u64> {
    let (unit, range) = value.split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (bounds, total) = range.split_once('/')?;
    let (start, end) = bounds.split_once('-')?;
    let total = if total == "*" {
        expected?
    } else {
        decimal(total)?
    };
    let end = decimal(end)?;
    (decimal(start)? == offset
        && offset <= end
        && end.checked_add(1) == Some(total)
        && expected.is_none_or(|n| n == total))
    .then_some(total)
}

impl Resource {
    pub fn from_response(response: &Response) -> Self {
        Self {
            url: response.url().clone(),
            date: one(response.headers(), header::DATE).cloned(),
            validator: Validator::read(response.headers()),
            modified: one(response.headers(), header::LAST_MODIFIED).cloned(),
        }
    }
    pub fn export(&self) -> Remote {
        let bytes = |h: &HeaderValue| h.as_bytes().to_vec();
        Remote {
            url: self.url.to_string(),
            tag: match &self.validator {
                Some(Validator::Tag(t)) => Some(bytes(t)),
                _ => None,
            },
            modified: self.modified.as_ref().map(bytes),
            date: if matches!(self.validator, Some(Validator::Modified(_))) {
                self.date.as_ref().map(bytes)
            } else {
                None
            },
        }
    }
    pub fn restore(remote: &Remote) -> Option<Self> {
        let mut headers = HeaderMap::new();
        for (name, v) in [
            (header::ETAG, &remote.tag),
            (header::LAST_MODIFIED, &remote.modified),
            (header::DATE, &remote.date),
        ] {
            if let Some(raw) = v {
                headers.insert(name, HeaderValue::from_bytes(raw).ok()?);
            }
        }
        Some(Self {
            url: super::filename::parse_url(&remote.url).ok()?,
            validator: Validator::read(&headers),
            modified: headers.get(header::LAST_MODIFIED).cloned(),
            date: headers.get(header::DATE).cloned(),
        })
    }
    pub fn pause_reason(&self) -> PauseReason {
        if self.validator.is_some() {
            PauseReason::Ready
        } else {
            PauseReason::Restart(NO_VALIDATOR)
        }
    }
    pub async fn resume(
        &self,
        client: &Client,
        offset: u64,
        expected: Option<u64>,
    ) -> Result<(Response, u64), PauseReason> {
        use PauseReason::{Restart, Retry};
        let validator = self.validator.as_ref().ok_or(Restart(NO_VALIDATOR))?;
        // Redirects are disabled. Never forward the validator or an offset to
        // another URL, even if that URL happens to return an identical ETag.
        let response = client
            .get(self.url.clone())
            .header(header::ACCEPT_ENCODING, "identity")
            .header(header::RANGE, format!("bytes={offset}-"))
            .header(header::IF_RANGE, validator.value().clone())
            .send()
            .await
            .map_err(|e| Retry(network_error(&e)))?;
        let headers = response.headers();
        let range = one(headers, header::CONTENT_RANGE).and_then(|v| v.to_str().ok());
        match response.status() {
            StatusCode::PARTIAL_CONTENT => {}
            StatusCode::OK => {
                return Err(Restart(
                    "The server sent the whole file. Restart to avoid mixing copies.",
                ));
            }
            StatusCode::RANGE_NOT_SATISFIABLE => {
                let reported = range
                    .and_then(|s| s.strip_prefix("bytes */"))
                    .and_then(decimal);
                return Err(Restart(
                    if reported.is_some_and(|n| n < offset || expected.is_some_and(|old| n != old))
                    {
                        CHANGED
                    } else {
                        "The server refused this position. The saved file cannot be verified."
                    },
                ));
            }
            StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS => {
                return Err(Retry("The server is busy. Try Resume again later."));
            }
            code if code.is_server_error() => {
                return Err(Retry("Temporary server error. Try Resume again later."));
            }
            _ => {
                return Err(Restart(
                    "The server refused to resume this link. Restart is required.",
                ));
            }
        }
        if response.url() != &self.url
            || !validator.matches(headers)
            || (headers.contains_key(header::LAST_MODIFIED)
                && self
                    .modified
                    .as_ref()
                    .is_some_and(|old| one(headers, header::LAST_MODIFIED) != Some(old)))
        {
            return Err(Restart(CHANGED));
        }
        if headers
            .get_all(header::CONTENT_ENCODING)
            .iter()
            .any(|v| !v.as_bytes().eq_ignore_ascii_case(b"identity"))
            || headers.get_all(header::CONTENT_TYPE).iter().any(|v| {
                v.to_str().map_or(true, |kind| {
                    kind.trim().to_ascii_lowercase().starts_with("multipart/")
                })
            })
        {
            return Err(Restart(UNSAFE));
        }
        let total = range
            .and_then(|v| end_of_file(v, offset, expected))
            .ok_or(Restart(UNSAFE))?;
        if response
            .content_length()
            .is_some_and(|len| len != total - offset)
            || (headers.contains_key(header::CONTENT_LENGTH)
                && one(headers, header::CONTENT_LENGTH)
                    .and_then(|h| h.to_str().ok())
                    .and_then(decimal)
                    != Some(total - offset))
        {
            return Err(Restart(UNSAFE));
        }
        Ok((response, total))
    }
}
