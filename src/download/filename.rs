use percent_encoding::percent_decode_str;
use reqwest::Url;

const INVALID_URL: &str = "Enter a complete HTTP or HTTPS address.";
const CREDENTIALS: &str = "Remove the username and password from the URL.";

pub fn parse_url(input: &str) -> Result<Url, &'static str> {
    let raw = input.trim();
    if raw.contains(['\\', '\r', '\n', '\t']) || raw.len() > 32_768 {
        return Err(INVALID_URL);
    }
    let (scheme, rest) = raw.split_once("://").ok_or(INVALID_URL)?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err("Only HTTP and HTTPS downloads are supported.");
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if host.is_empty() {
        return Err(INVALID_URL);
    }
    if host.contains('@') {
        return Err(CREDENTIALS);
    }
    let mut url = Url::parse(raw).map_err(|_| INVALID_URL)?;
    if url.host_str().is_none() || url.port() == Some(0) {
        return Err(INVALID_URL);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(CREDENTIALS);
    }
    url.set_fragment(None);
    Ok(url)
}

pub fn validate(name: &str) -> Result<(), &'static str> {
    if name.trim().is_empty() {
        return Err("Enter a filename.");
    }
    if name.encode_utf16().count() > 220 {
        return Err("Shorten the filename to 220 characters or fewer.");
    }
    if name.ends_with([' ', '.']) || name.starts_with(' ') {
        return Err("Remove outer spaces and trailing periods.");
    }
    if name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || name.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return Err("Use a filename without paths or invalid Windows characters.");
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let device = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    if matches!(
        stem.as_str(),
        "NUL" | "AUX" | "CON" | "PRN" | "CLOCK$" | "CONIN$" | "CONOUT$"
    ) || device.is_some_and(|n| {
        matches!(
            n,
            "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
        )
    }) {
        return Err("Choose a different name. Windows reserves this one.");
    }
    Ok(())
}

fn url_name(url: &Url) -> Option<String> {
    let tail = url.path_segments()?.next_back()?;
    let decoded = percent_decode_str(tail).decode_utf8().ok()?;
    validate(&decoded).ok()?;
    Some(decoded.into_owned())
}

pub fn suggestion(url: &Url) -> String {
    url_name(url).unwrap_or_else(|| "download.bin".into())
}

// Split only between parameters. A quoted filename can itself contain semicolons.
fn disposition(value: &str) -> Option<String> {
    let mut quoted = false;
    let mut plain = None;
    for part in value
        .split(|c| {
            if c == '"' {
                quoted = !quoted;
            }
            c == ';' && !quoted
        })
        .skip(1)
    {
        let Some((key, raw)) = part.trim().split_once('=') else {
            continue;
        };
        let value = raw.trim();
        if key.trim().eq_ignore_ascii_case("filename*") {
            let mut fields = value.splitn(3, '\'');
            if fields.next()?.eq_ignore_ascii_case("UTF-8")
                && fields.next().is_some()
                && let Some(data) = fields.next()
                && let Ok(name) = percent_decode_str(data).decode_utf8()
                && validate(&name).is_ok()
            {
                return Some(name.into_owned());
            }
        } else if key.trim().eq_ignore_ascii_case("filename") {
            let name = value
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(value);
            if validate(name).is_ok() {
                plain = Some(name.to_owned());
            }
        }
    }
    plain
}

pub fn choose(
    edited: Option<&str>,
    header: Option<&str>,
    redirected: &Url,
    original: &Url,
) -> String {
    edited
        .map(str::to_owned)
        .or_else(|| header.and_then(disposition))
        .or_else(|| url_name(redirected))
        .unwrap_or_else(|| suggestion(original))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_scheme_authority_and_credentials() {
        let good = parse_url(" https://example.org/a%20b.ZIP?key=private#id ").unwrap();
        assert_eq!(suggestion(&good), "a b.ZIP");
        assert_eq!(good.query(), Some("key=private"));
        assert!(good.fragment().is_none());
        for bad in [
            "ftp://host/x",
            "file:///a",
            "http:///a",
            "http://u:pw@host/a",
            "https://@a",
            "http://a:0",
            "a",
            "https://",
        ] {
            assert!(parse_url(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn rejects_path_injection_and_reserved_names() {
        for bad in [
            "",
            "  ",
            ".",
            "..",
            "../x",
            r"..\x",
            r"C:\tmp",
            r"\\server\file",
            "a:b",
            "aux",
            "PRN .log",
            "con",
            "cOm1.txt",
            "NUL.tar.gz",
            "LPT²",
            "conout$",
            "x.",
            "a ",
            "x|y",
            "x*",
            "a\u{202e}txt",
            "a\0",
        ] {
            assert!(validate(bad).is_err(), "{bad}");
        }
        assert!(validate(&"a".repeat(221)).is_err());
        assert!(validate("春 1.zip").is_ok());
        assert_eq!(
            suggestion(&parse_url("https://a/%2E%2E%2Fevil").unwrap()),
            "download.bin"
        );
    }
    #[test]
    fn explicit_server_redirect_original_and_fallback() {
        let a = parse_url("https://x/a").unwrap();
        let b = parse_url("https://x/b").unwrap();
        let root = parse_url("https://x/").unwrap();
        let h = Some("attachment; filename=\"one;two\"; filename*=UTF-8'en'caf%C3%A9.zip");
        assert_eq!(choose(Some("mine"), h, &b, &a), "mine");
        assert_eq!(choose(None, h, &b, &a), "café.zip");
        assert_eq!(
            choose(None, Some("inline; filename=\"one;two\""), &b, &a),
            "one;two"
        );
        assert_eq!(
            choose(None, Some("attachment; filename=..\\evil"), &b, &a),
            "b"
        );
        assert_eq!(choose(None, None, &root, &a), "a");
        assert_eq!(choose(None, None, &root, &root), "download.bin");
    }
}
