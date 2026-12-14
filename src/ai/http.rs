//! HTTP for the assistant providers.
//!
//! `ureq` rather than an async client: GeoverseGIS has no runtime and does
//! not need one. Every request runs on a worker thread that is already
//! blocking on GDAL half the time.
//!
//! One configuration choice is load-bearing. ureq treats a 4xx or 5xx as an
//! `Err` by default, which discards the response body — and the body is
//! exactly where the provider explains itself ("invalid x-api-key",
//! "rate_limit_error", "model not found"). Turning that off and inspecting
//! the status by hand is what makes the error messages useful instead of
//! "HTTP 400".

use std::time::Duration;

/// What went wrong talking to a provider.
#[derive(Clone, Debug)]
pub enum HttpError {
    /// The request never reached the server.
    Transport(String),
    /// The server answered with a non-2xx status.
    Status {
        code: u16,
        provider: &'static str,
        /// The provider's own message, when it sent one.
        message: String,
    },
    /// 2xx, but the body was not what the provider's schema promises.
    Decode(String),
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpError::Transport(e) => write!(
                f,
                "Could not reach the provider: {e}. Check the network and any proxy."
            ),
            HttpError::Status {
                code,
                provider,
                message,
            } => {
                // The status alone is rarely actionable; the advice is.
                let hint = match code {
                    401 | 403 => " — the API key was rejected. Check it in Assistant settings.",
                    404 => " — the model name was not recognised by this account.",
                    413 => " — the request was too large; start a new conversation.",
                    429 => " — rate limited. Wait a moment and try again.",
                    500..=599 => " — the provider is having trouble; try again shortly.",
                    _ => "",
                };
                if message.is_empty() {
                    write!(f, "{provider} returned HTTP {code}{hint}")
                } else {
                    write!(f, "{provider} returned HTTP {code}{hint}\n{message}")
                }
            }
            HttpError::Decode(e) => write!(f, "The provider's reply could not be read: {e}"),
        }
    }
}

impl std::error::Error for HttpError {}

/// A successful or failed HTTP exchange, with the body either way.
pub struct Reply {
    pub status: u16,
    pub body: String,
}

impl Reply {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// Build the shared agent.
///
/// The timeout is generous because a long tool-using turn can legitimately
/// take a minute or more, but it is finite: without it a stalled connection
/// would pin a worker thread for the life of the process.
pub fn agent() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(180)))
        // See the module note: keep the body on error statuses.
        .http_status_as_error(false)
        .build();
    ureq::Agent::new_with_config(config)
}

/// POST a JSON body and return the status and body, whatever the status.
pub fn post_json(
    agent: &ureq::Agent,
    url: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Result<Reply, HttpError> {
    let mut request = agent.post(url).header("content-type", "application/json");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let mut response = request
        .send(body)
        .map_err(|e| HttpError::Transport(e.to_string()))?;
    let status = response.status().as_u16();
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| HttpError::Transport(e.to_string()))?;
    Ok(Reply { status, body })
}

/// Pull a human-readable message out of a provider's error body.
///
/// Anthropic and OpenAI both nest it under `error`, but not identically, and
/// a gateway in front of either may return plain text or HTML. Falling back
/// to a truncated raw body beats showing nothing.
pub fn error_message(body: &str) -> String {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
        for path in [
            &["error", "message"][..],
            &["error", "type"][..],
            &["message"][..],
            &["detail"][..],
        ] {
            let mut node = &v;
            for key in path {
                node = &node[*key];
            }
            if let Some(s) = node.as_str() {
                if !s.is_empty() {
                    return s.to_string();
                }
            }
        }
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // An HTML error page is noise; say so rather than pasting a document.
    if trimmed.starts_with('<') {
        return "the provider returned an HTML error page, not JSON".to_string();
    }
    trimmed.chars().take(400).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_anthropic_style_errors() {
        let body = r#"{"type":"error","error":{"type":"authentication_error",
                       "message":"invalid x-api-key"}}"#;
        assert_eq!(error_message(body), "invalid x-api-key");
    }

    #[test]
    fn reads_openai_style_errors() {
        let body = r#"{"error":{"message":"The model `gpt-nope` does not exist",
                       "type":"invalid_request_error","code":"model_not_found"}}"#;
        assert!(error_message(body).contains("does not exist"));
    }

    #[test]
    fn falls_back_to_the_error_type_when_there_is_no_message() {
        let body = r#"{"error":{"type":"overloaded_error"}}"#;
        assert_eq!(error_message(body), "overloaded_error");
    }

    #[test]
    fn handles_flat_and_fastapi_shapes() {
        assert_eq!(error_message(r#"{"message":"nope"}"#), "nope");
        assert_eq!(error_message(r#"{"detail":"not found"}"#), "not found");
    }

    #[test]
    fn truncates_unstructured_bodies_and_names_html() {
        let long = "x".repeat(2000);
        assert_eq!(error_message(&long).chars().count(), 400);
        assert!(error_message("<html><body>502</body></html>").contains("HTML"));
        assert_eq!(error_message("   "), "");
        assert_eq!(error_message(""), "");
    }

    #[test]
    fn status_errors_carry_actionable_advice() {
        let unauthorized = HttpError::Status {
            code: 401,
            provider: "Anthropic",
            message: "invalid x-api-key".into(),
        }
        .to_string();
        assert!(unauthorized.contains("API key"));
        assert!(unauthorized.contains("invalid x-api-key"));

        let limited = HttpError::Status {
            code: 429,
            provider: "OpenAI",
            message: String::new(),
        }
        .to_string();
        assert!(limited.contains("Rate limited") || limited.contains("rate limited"));
        assert!(!limited.contains('\n'), "an empty body adds no second line");

        let server = HttpError::Status {
            code: 503,
            provider: "Anthropic",
            message: String::new(),
        }
        .to_string();
        assert!(server.contains("try again"));
    }

    #[test]
    fn success_range_is_inclusive_of_2xx_only() {
        for (code, ok) in [
            (199, false),
            (200, true),
            (204, true),
            (299, true),
            (300, false),
        ] {
            let r = Reply {
                status: code,
                body: String::new(),
            };
            assert_eq!(r.is_success(), ok, "{code}");
        }
    }
}
