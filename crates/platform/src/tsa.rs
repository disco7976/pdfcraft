//! The network half of a document timestamp: an RFC 3161 query posted to the timestamp
//! authority the person configured, its DER response returned for the signer to check. No
//! authority is built in and none is asked without a URL from the person, so nothing about a
//! document leaves the computer unasked; only the document's digest is sent.

#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

/// The largest response read: a token with its certificate chain is a few kilobytes.
#[cfg(not(target_arch = "wasm32"))]
const MAX_RESPONSE: u64 = 4 * 1024 * 1024;

/// Whether `url` is an address a timestamp query can go to (http or https, with a host).
pub fn valid_url(url: &str) -> bool {
    let url = url.trim();
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"));
    rest.is_some_and(|r| r.split(['/', '?', '#']).next().is_some_and(|host| !host.is_empty() && !host.contains(char::is_whitespace)))
}

/// Post `request` (a DER `TimeStampReq`) to the authority at `url` and return its DER
/// `TimeStampResp`. Plain http is allowed, as most public authorities serve it: the token is
/// signed by the authority and checked before it is used.
#[cfg(not(target_arch = "wasm32"))]
pub fn query(url: &str, request: &[u8]) -> Result<Vec<u8>, String> {
    let url = url.trim();
    if !valid_url(url) {
        return Err(format!("{url} is not a timestamp server address (it starts with http:// or https://)"));
    }
    let agent = ureq::Agent::config_builder()
        .tls_config(ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .user_agent(concat!("SXPDF/", env!("CARGO_PKG_VERSION")))
        .build()
        .new_agent();
    let mut response = agent
        .post(url)
        .header("Content-Type", "application/timestamp-query")
        .header("Accept", "application/timestamp-reply")
        .send(request)
        .map_err(|e| format!("couldn't reach the timestamp server: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("the timestamp server answered {status}"));
    }
    response.body_mut().with_config().limit(MAX_RESPONSE).read_to_vec().map_err(|e| format!("couldn't read the timestamp server's answer: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_addresses_with_a_host_are_queried() {
        assert!(valid_url("http://timestamp.example.com"));
        assert!(valid_url(" https://tsa.example.com/tsr "));
        assert!(!valid_url("ftp://tsa.example.com"));
        assert!(!valid_url("https://"));
        assert!(!valid_url("timestamp.example.com"));
        #[cfg(not(target_arch = "wasm32"))]
        assert!(query("file:///etc/passwd", b"x").is_err());
    }
}
