//! Optional, strictly opt-in local-only AI adapter interface for Vellum Suite.
//!
//! Zero model weights, zero network dependencies, zero telemetry.
//! Local AI is disabled by default and never auto-connects to any endpoint.

use crate::{Result, VellumError};
use serde::{Deserialize, Serialize};
use std::net::{Ipv4Addr, Ipv6Addr};

/// Compile-time guarantee: this adapter interface emits zero cloud telemetry.
pub const NO_CLOUD_TELEMETRY: bool = true;
/// Compile-time guarantee: local AI features require explicit user opt-in.
pub const REQUIRES_OPT_IN: bool = true;

/// Configuration for an optional user-supplied local AI runtime.
///
/// Defaults to strictly disabled with no endpoint and no model configured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalAiConfig {
    pub enabled: bool,
    pub endpoint: Option<String>,
    pub model: Option<String>,
}

impl Default for LocalAiConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            endpoint: None,
            model: None,
        }
    }
}

impl LocalAiConfig {
    /// Validates the configuration under the default loopback-only policy.
    ///
    /// Rejects non-loopback remote endpoints unless the caller explicitly opts in
    /// via [`Self::validate_with_policy`]. Never initiates any network connection.
    pub fn validate(&self) -> Result<()> {
        self.validate_with_policy(false)
    }

    /// Validates the configuration with an explicit policy for remote endpoints.
    ///
    /// Even when `allow_remote` is `true`, this only checks syntax and never
    /// auto-connects to the endpoint.
    pub fn validate_with_policy(&self, allow_remote: bool) -> Result<()> {
        if let Some(raw) = &self.endpoint {
            if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
                return Err(VellumError::Validation(
                    "Local AI endpoint cannot contain whitespace or control characters".into(),
                ));
            }
            let parsed = parse_http_endpoint(raw)?;
            if !allow_remote && !parsed.is_loopback() {
                return Err(VellumError::Security(format!(
                    "Remote non-loopback local AI endpoint rejected: {raw}"
                )));
            }
        }
        if let Some(model) = &self.model
            && model.trim().is_empty()
        {
            return Err(VellumError::Validation(
                "Local AI model name cannot be empty".into(),
            ));
        }
        if self.enabled && self.endpoint.is_none() {
            return Err(VellumError::Validation(
                "Enabled local AI config requires an explicit endpoint".into(),
            ));
        }
        Ok(())
    }

    /// Returns `true` if `endpoint` is present and resolves to a loopback host.
    pub fn has_loopback_endpoint(&self) -> bool {
        self.endpoint.as_deref().is_some_and(is_loopback_endpoint)
    }
}

/// Returns `true` if `endpoint` is a valid `http://` or `https://` URL pointing
/// to a loopback address (`localhost`, `127.0.0.0/8`, or `[::1]`).
pub fn is_loopback_endpoint(endpoint: &str) -> bool {
    if endpoint
        .chars()
        .any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }
    parse_http_endpoint(endpoint).is_ok_and(|ep| ep.is_loopback())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ParsedHost<'a> {
    Ipv4(Ipv4Addr),
    Ipv6(Ipv6Addr),
    Name(&'a str),
}

impl ParsedHost<'_> {
    fn is_loopback(&self) -> bool {
        match self {
            Self::Ipv4(ip) => ip.is_loopback(),
            Self::Ipv6(ip) => ip.is_loopback(),
            Self::Name(name) => name.eq_ignore_ascii_case("localhost"),
        }
    }
}

fn parse_http_endpoint(endpoint: &str) -> Result<ParsedHost<'_>> {
    if endpoint.is_empty() {
        return Err(VellumError::Validation(
            "Local AI endpoint cannot be empty".into(),
        ));
    }
    if endpoint
        .chars()
        .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(VellumError::Security(
            "Local AI endpoint must not contain whitespace or control characters".into(),
        ));
    }
    let rest = if let Some(after) = strip_scheme_ascii_case(endpoint, "http://") {
        after
    } else if let Some(after) = strip_scheme_ascii_case(endpoint, "https://") {
        after
    } else {
        return Err(VellumError::Security(
            "Local AI endpoint must use http:// or https:// scheme".into(),
        ));
    };

    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return Err(VellumError::Validation(
            "Local AI endpoint is missing host".into(),
        ));
    }
    if authority.contains('@') {
        return Err(VellumError::Security(
            "Local AI endpoint must not embed userinfo credentials".into(),
        ));
    }

    if let Some(after_bracket) = authority.strip_prefix('[') {
        let close = after_bracket.find(']').ok_or_else(|| {
            VellumError::Validation("Malformed IPv6 literal in local AI endpoint".into())
        })?;
        let ip_str = &after_bracket[..close];
        let tail = &after_bracket[close + 1..];
        if !tail.is_empty() {
            let port_str = tail.strip_prefix(':').ok_or_else(|| {
                VellumError::Validation("Malformed port in local AI endpoint".into())
            })?;
            parse_port(port_str)?;
        }
        let ip: Ipv6Addr = ip_str.parse().map_err(|_| {
            VellumError::Validation("Invalid IPv6 address in local AI endpoint".into())
        })?;
        return Ok(ParsedHost::Ipv6(ip));
    }

    let host = if let Some((h, port_str)) = authority.rsplit_once(':') {
        parse_port(port_str)?;
        h
    } else {
        authority
    };
    if host.is_empty() {
        return Err(VellumError::Validation(
            "Local AI endpoint is missing host".into(),
        ));
    }
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return Ok(ParsedHost::Ipv4(ip));
    }
    Ok(ParsedHost::Name(host))
}

fn strip_scheme_ascii_case<'a>(input: &'a str, scheme: &str) -> Option<&'a str> {
    let prefix = input.get(..scheme.len())?;
    prefix
        .eq_ignore_ascii_case(scheme)
        .then_some(&input[scheme.len()..])
}

fn parse_port(port_str: &str) -> Result<u16> {
    let port: u16 = port_str
        .parse()
        .map_err(|_| VellumError::Validation("Invalid port in local AI endpoint".into()))?;
    if port == 0 {
        return Err(VellumError::Validation(
            "Local AI endpoint port must be between 1 and 65535".into(),
        ));
    }
    Ok(port)
}

/// Request payload passed to an optional local AI adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalAiRequest {
    pub prompt: String,
    pub system: Option<String>,
    pub max_tokens: Option<u32>,
}

impl LocalAiRequest {
    pub fn new(prompt: impl Into<String>) -> Self {
        Self {
            prompt: prompt.into(),
            system: None,
            max_tokens: None,
        }
    }
}

/// Response returned by an optional local AI adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalAiResponse {
    pub text: String,
    pub model: String,
}

/// Pure, zero-network adapter trait for optional local AI backends.
pub trait LocalAiAdapter {
    fn name(&self) -> &str;
    fn is_enabled(&self) -> bool;
    fn generate(&self, request: &LocalAiRequest) -> Result<LocalAiResponse>;
}

/// Default no-op adapter keeping local AI strictly disabled until opted in.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DisabledLocalAi;

impl LocalAiAdapter for DisabledLocalAi {
    fn name(&self) -> &str {
        "disabled"
    }

    fn is_enabled(&self) -> bool {
        false
    }

    fn generate(&self, _request: &LocalAiRequest) -> Result<LocalAiResponse> {
        Err(VellumError::Unsupported(
            "Local AI is disabled by default".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_ai_invariants_and_default_config() {
        assert!(NO_CLOUD_TELEMETRY);
        assert!(REQUIRES_OPT_IN);

        let cfg = LocalAiConfig::default();
        assert_eq!(
            cfg,
            LocalAiConfig {
                enabled: false,
                endpoint: None,
                model: None,
            }
        );
        assert!(cfg.validate().is_ok());
        assert!(!cfg.has_loopback_endpoint());
    }

    #[test]
    fn disabled_adapter_rejects_requests() {
        let adapter = DisabledLocalAi;
        assert_eq!(adapter.name(), "disabled");
        assert!(!adapter.is_enabled());

        let err = adapter
            .generate(&LocalAiRequest::new("Summarize this note"))
            .unwrap_err();
        assert!(matches!(err, VellumError::Unsupported(_)));
        assert!(err.to_string().contains("Local AI is disabled by default"));
    }

    #[test]
    fn loopback_endpoints_accepted_and_remote_rejected_by_default() {
        for ep in [
            "http://localhost:11434",
            "https://LOCALHOST:8080/v1/chat",
            "http://127.0.0.1:1234",
            "http://127.0.0.5:8000/api",
            "http://[::1]:11434/api/generate",
        ] {
            assert!(is_loopback_endpoint(ep), "expected loopback for {ep}");
            let cfg = LocalAiConfig {
                enabled: true,
                endpoint: Some(ep.into()),
                model: Some("local-model".into()),
            };
            assert!(cfg.validate().is_ok(), "expected valid config for {ep}");
            assert!(cfg.has_loopback_endpoint());
        }

        for remote in [
            "https://api.example.com/v1",
            "http://192.168.1.42:11434",
            "http://0.0.0.0:11434",
            "http://[::2]:11434",
            "http://fe80::1:11434",
        ] {
            assert!(
                !is_loopback_endpoint(remote),
                "expected remote for {remote}"
            );
            let cfg = LocalAiConfig {
                enabled: true,
                endpoint: Some(remote.into()),
                model: Some("local-model".into()),
            };
            assert!(
                matches!(cfg.validate(), Err(VellumError::Security(_))),
                "expected security error for {remote}"
            );
            assert!(
                cfg.validate_with_policy(true).is_ok(),
                "expected explicit opt-in to accept {remote}"
            );
        }
    }

    #[test]
    fn rejects_malformed_and_unsafe_endpoints() {
        for bad in [
            "",
            "ftp://localhost:21",
            "file:///tmp/model",
            "http://user:pass@localhost:11434",
            "http://localhost:0",
            "http://localhost:99999",
            "http://localhost:abc",
            "http://[::1",
            "http://localhost:11434/bad path",
            "http://localhost:11434\n",
            "http:///path",
        ] {
            let cfg = LocalAiConfig {
                enabled: true,
                endpoint: Some(bad.into()),
                model: Some("m".into()),
            };
            assert!(
                cfg.validate_with_policy(true).is_err(),
                "expected rejection for {bad:?}"
            );
        }
    }

    #[test]
    fn rejects_enabled_without_endpoint_and_blank_model() {
        let missing_ep = LocalAiConfig {
            enabled: true,
            endpoint: None,
            model: Some("m".into()),
        };
        assert!(matches!(
            missing_ep.validate(),
            Err(VellumError::Validation(_))
        ));

        let blank_model = LocalAiConfig {
            enabled: false,
            endpoint: None,
            model: Some("   ".into()),
        };
        assert!(matches!(
            blank_model.validate(),
            Err(VellumError::Validation(_))
        ));
    }

    #[test]
    fn config_serde_roundtrip() {
        let cfg = LocalAiConfig::default();
        let json = serde_json::to_string(&cfg).unwrap();
        let back: LocalAiConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back, cfg);
    }
}
