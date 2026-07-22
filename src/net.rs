//! Outbound HTTP, for the `network` permission.
//!
//! Not in plans.md, and the only capability in the whole system that reaches off this
//! machine. It exists because "needs curl" is a reasonable request and because a
//! package manager that can only install from local disk is half a package manager.
//!
//! Deliberately small: one function, one blocking request, a hard timeout, a size cap,
//! and only `http` and `https`. There is no cookie jar, no redirect-following beyond
//! what the client does by default, no file:// and no arbitrary schemes -- a sandboxed
//! package must not be able to turn "fetch a URL" into "read the disk".
//!
//! Synchronous is a real limitation: the frame loop stops while a request is in flight.
//! An asynchronous version needs a job system that does not exist yet, and a blocking
//! call with a visible timeout is more honest than a fake future that stalls just as
//! long.

use std::time::Duration;

use anyhow::{bail, Context, Result};

/// How long a request may take before it is abandoned. Short on purpose: every
/// millisecond here is a millisecond the desktop is frozen.
const TIMEOUT: Duration = Duration::from_secs(5);

/// Largest response body we will read into memory.
const MAX_BODY: usize = 8 * 1024 * 1024;

/// Perform one request and return `(status, body)`.
pub fn request(method: &str, url: &str, body: &str) -> Result<(u16, String)> {
    let method = method.trim().to_ascii_uppercase();
    if !matches!(method.as_str(), "GET" | "POST" | "PUT" | "DELETE" | "HEAD") {
        bail!("unsupported HTTP method {method:?}");
    }

    let lower = url.trim().to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        bail!("only http:// and https:// URLs are allowed, got {url:?}");
    }

    #[cfg(feature = "network")]
    {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .user_agent(concat!("RetrOS/", env!("CARGO_PKG_VERSION")))
            // A 404 is an answer, not a transport failure. The caller asked for the
            // status; turning every non-2xx into an error would hide it.
            .http_status_as_error(false)
            .build()
            .new_agent();

        let mut response = match method.as_str() {
            "GET" => agent.get(url).call(),
            "HEAD" => agent.head(url).call(),
            "DELETE" => agent.delete(url).call(),
            "POST" => agent.post(url).send(body),
            _ => agent.put(url).send(body),
        }
        .with_context(|| format!("requesting {url}"))?;

        let status = response.status().as_u16();
        let text = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY as u64)
            .read_to_string()
            .unwrap_or_default();
        Ok((status, text))
    }

    #[cfg(not(feature = "network"))]
    {
        let _ = body;
        bail!("this build of RetrOS has no network support (the `network` feature is off)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_http_urls_are_accepted() {
        for bad in ["file:///etc/passwd", "ftp://example.com", "/etc/passwd", "javascript:x"] {
            let err = request("GET", bad, "").unwrap_err().to_string();
            assert!(err.contains("only http"), "{bad}: {err}");
        }
    }

    #[test]
    fn unknown_methods_are_refused_before_any_connection() {
        let err = request("CONNECT", "http://example.com", "").unwrap_err().to_string();
        assert!(err.contains("unsupported"), "{err}");
    }
}
