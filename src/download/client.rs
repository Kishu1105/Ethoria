use super::filename::parse_url;
use reqwest::{Client, Response, StatusCode, Url, header};
use std::{error::Error, time::Duration};

pub fn build() -> Result<Client, &'static str> {
    build_with_pool(1)
}

pub(super) fn build_with_pool(idle: usize) -> Result<Client, &'static str> {
    Client::builder()
        .user_agent(concat!("Ethoria/", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .pool_max_idle_per_host(idle)
        .build()
        .map_err(|_| "Could not initialize HTTPS support.")
}

pub(super) fn redirect(from: &Url, location: &str) -> Result<Url, &'static str> {
    let next = from
        .join(location)
        .map_err(|_| "Invalid redirect address.")?;
    let next = parse_url(next.as_str())?;
    if from.scheme() == "https" && next.scheme() != "https" {
        return Err("Blocked an insecure redirect from HTTPS to HTTP.");
    }
    Ok(next)
}

pub async fn get(
    client: &Client,
    original: &Url,
    retry: &mut super::retry::Backoff,
) -> Result<Response, &'static str> {
    let mut url = original.clone();
    for _ in 0..=10 {
        retry.enter(&url).await;
        let response = client
            .get(url.clone())
            .header(header::ACCEPT_ENCODING, "identity")
            .send()
            .await
            .map_err(|e| retry.network(&e))?;
        let code = response.status();
        if matches!(code.as_u16(), 301 | 302 | 303 | 307 | 308) {
            let target = response
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or("The server sent a redirect without a valid address.")?;
            url = redirect(&url, target)?;
            continue;
        }
        if code == StatusCode::PARTIAL_CONTENT
            || response.headers().contains_key(header::CONTENT_RANGE)
        {
            return Err("The server sent only part of the file.");
        }
        if !code.is_success() {
            retry.response(&response);
            return Err(match code.as_u16() {
                403 => "HTTP 403 — Access denied.",
                404 => "HTTP 404 — File not found.",
                429 => "HTTP 429 — Too many requests. Retry later.",
                500..=599 => "HTTP 5xx — Server error. Retry later.",
                _ => "The server refused the download.",
            });
        }
        if response
            .headers()
            .get_all(header::CONTENT_ENCODING)
            .iter()
            .any(|v| !v.as_bytes().eq_ignore_ascii_case(b"identity"))
        {
            return Err("Unexpected transfer encoding. Request the direct file URL.");
        }
        return Ok(response);
    }
    Err("Too many redirects.")
}

// Only these fixed descriptions reach the UI. Never forward the URL or error chain.
pub const TLS_ERROR: &str = "HTTPS failed. Check the server’s TLS certificate.";
pub fn network_error(err: &reqwest::Error) -> &'static str {
    if err.is_timeout() {
        return "The connection timed out. Check the network and retry.";
    }
    let mut source = err.source();
    while let Some(cause) = source {
        let description = cause.to_string().to_ascii_lowercase();
        if description.contains("certificate") || description.contains("tls") {
            return TLS_ERROR;
        }
        if description.contains("dns")
            || description.contains("lookup address")
            || description.contains("host is known")
        {
            return "DNS lookup failed. Check the server name.";
        }
        source = cause.source();
    }
    if err.is_connect() {
        "Could not connect to the server."
    } else {
        "Connection interrupted. Retry the download."
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_unsafe_redirects() {
        let base = parse_url("https://host/a").unwrap();
        for url in ["http://host/x", "file:///tmp", "//name:password@host/"] {
            assert!(redirect(&base, url).is_err());
        }
        assert_eq!(redirect(&base, "b").unwrap().as_str(), "https://host/b");
    }
}
