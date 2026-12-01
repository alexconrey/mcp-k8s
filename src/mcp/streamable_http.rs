//! Streamable HTTP rules of protocol revision 2026-07-28: the request
//! headers that mirror the JSON-RPC body, their value encoding, and the HTTP
//! status of each outcome.
//!
//! [`crate::mcp::revision::classify_request`] runs these checks when you pass
//! it the request's headers, so most servers only need [`status_for_error`]
//! from here. Requests of the 2025-11-25 revision are never checked.
//!
//! - Every 2026-07-28 request carries `MCP-Protocol-Version` (equal to its
//!   `_meta` protocol version) and `Mcp-Method` (equal to `method`).
//! - `tools/call`, `prompts/get` and `resources/read` also carry `Mcp-Name`
//!   ([`mcp_name_field`]), which may be Base64-encoded
//!   ([`decode_header_value`]).
//! - A missing, malformed or disagreeing header is `HeaderMismatch`
//!   (`-32020`) with `400 Bad Request`.
//! - `Mcp-Param-*` headers mirror tool arguments annotated with
//!   `x-mcp-header`. The mcp-k8s tools declare none, so these headers are
//!   ignored.

use base64::Engine;
use http::{HeaderMap, StatusCode};

use crate::mcp::protocol::JsonRpcError;

/// The protocol version header, lowercase (header names are
/// case-insensitive).
pub const MCP_PROTOCOL_VERSION_HEADER: &str = "mcp-protocol-version";
/// The header mirroring the JSON-RPC `method`.
pub const MCP_METHOD_HEADER: &str = "mcp-method";
/// The header mirroring `params.name` or `params.uri` (see
/// [`mcp_name_field`]).
pub const MCP_NAME_HEADER: &str = "mcp-name";

/// The `params` field that `Mcp-Name` mirrors for `method`: `name` for
/// `tools/call` and `prompts/get`, `uri` for `resources/read`. `None` for
/// every other method (no `Mcp-Name` is required).
pub fn mcp_name_field(method: &str) -> Option<&'static str> {
    match method {
        "tools/call" | "prompts/get" => Some("name"),
        "resources/read" => Some("uri"),
        _ => None,
    }
}

/// Decode a header value that may use the Base64 sentinel form
/// `=?base64?{value}?=` (for values that aren't plain ASCII). Plain values
/// are returned unchanged. `None` for a malformed sentinel (invalid or
/// non-canonical Base64, or not UTF-8), so a corrupt header never matches a
/// body value.
pub fn decode_header_value(value: &str) -> Option<String> {
    let Some(payload) = value
        .strip_prefix("=?base64?")
        .and_then(|rest| rest.strip_suffix("?="))
    else {
        return Some(value.to_string());
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(payload)
        .ok()?;
    String::from_utf8(bytes).ok()
}

/// The HTTP status for a JSON-RPC error that a 2026-07-28 request's handler
/// (or the method lookup) produced: `404 Not Found` for `-32601`, `400 Bad
/// Request` for `-32021`, and `200 OK` for every other code, which travels
/// in the JSON-RPC body. Rejections from
/// [`crate::mcp::revision::classify_request`] carry their own status.
pub fn status_for_error(code: i32) -> StatusCode {
    match code {
        JsonRpcError::METHOD_NOT_FOUND => StatusCode::NOT_FOUND,
        JsonRpcError::MISSING_REQUIRED_CLIENT_CAPABILITY => StatusCode::BAD_REQUEST,
        _ => StatusCode::OK,
    }
}

/// One standard header as received.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Header {
    Missing,
    /// More than one value: readers taking the first and the last copy would
    /// disagree.
    Repeated,
    /// Not visible ASCII.
    Invalid,
    /// The value, without surrounding whitespace.
    Value(String),
}

impl Header {
    fn read(headers: &HeaderMap, name: &str) -> Self {
        let mut values = headers.get_all(name).iter();
        let Some(first) = values.next() else {
            return Self::Missing;
        };
        if values.next().is_some() {
            return Self::Repeated;
        }
        match first.to_str() {
            // RFC 9110 field values exclude the optional whitespace around them.
            Ok(v) => Self::Value(v.trim_matches([' ', '\t']).to_string()),
            Err(_) => Self::Invalid,
        }
    }

    /// The value, if the header was sent once with valid characters.
    pub(crate) fn value(&self) -> Option<&str> {
        match self {
            Self::Value(v) => Some(v),
            _ => None,
        }
    }

    /// `Err` for a repeated or invalid header, naming it.
    fn check(&self, name: &str) -> Result<(), JsonRpcError> {
        match self {
            Self::Repeated => Err(JsonRpcError::header_mismatch(format!(
                "the {name} header appears more than once"
            ))),
            Self::Invalid => Err(JsonRpcError::header_mismatch(format!(
                "the {name} header contains invalid characters"
            ))),
            _ => Ok(()),
        }
    }
}

/// The three standard headers of a request.
#[derive(Clone, Debug)]
pub(crate) struct StandardHeaders {
    pub(crate) version: Header,
    pub(crate) method: Header,
    pub(crate) name: Header,
}

impl StandardHeaders {
    pub(crate) fn read(headers: &HeaderMap) -> Self {
        Self {
            version: Header::read(headers, MCP_PROTOCOL_VERSION_HEADER),
            method: Header::read(headers, MCP_METHOD_HEADER),
            name: Header::read(headers, MCP_NAME_HEADER),
        }
    }

    /// The cross-checks that run before the supported-version check: a
    /// version or method header that is present must be well-formed and
    /// equal the body.
    pub(crate) fn check_present(&self, version: &str, method: &str) -> Result<(), JsonRpcError> {
        self.version.check("MCP-Protocol-Version")?;
        if let Some(v) = self.version.value() {
            if v != version {
                return Err(JsonRpcError::header_mismatch(format!(
                    "MCP-Protocol-Version header value '{v}' does not match body value '{version}'"
                )));
            }
        }
        self.method.check("Mcp-Method")?;
        if let Some(m) = self.method.value() {
            if m != method {
                return Err(JsonRpcError::header_mismatch(format!(
                    "Mcp-Method header value '{m}' does not match body value '{method}'"
                )));
            }
        }
        Ok(())
    }

    /// The presence checks and the `Mcp-Name` cross-check, for a request whose
    /// version is supported.
    pub(crate) fn check_required(
        &self,
        method: &str,
        params: &serde_json::Value,
    ) -> Result<(), JsonRpcError> {
        if self.version == Header::Missing {
            return Err(JsonRpcError::header_mismatch(
                "the required MCP-Protocol-Version header is missing",
            ));
        }
        if self.method == Header::Missing {
            return Err(JsonRpcError::header_mismatch(
                "the required Mcp-Method header is missing",
            ));
        }
        let Some(field) = mcp_name_field(method) else {
            return Ok(());
        };
        // Without the body value, the handler reports the missing parameter.
        let body = params.get(field).and_then(serde_json::Value::as_str);
        self.name.check("Mcp-Name")?;
        match (self.name.value(), body) {
            (None, None) => Ok(()),
            (None, Some(_)) => Err(JsonRpcError::header_mismatch(format!(
                "the required Mcp-Name header is missing (params.{field} is set)"
            ))),
            (Some(raw), body) => {
                let Some(decoded) = decode_header_value(raw) else {
                    return Err(JsonRpcError::header_mismatch(
                        "the Mcp-Name header has an invalid Base64 value",
                    ));
                };
                match body {
                    Some(body) if body != decoded => Err(JsonRpcError::header_mismatch(format!(
                        "Mcp-Name header value '{raw}' does not match body value '{body}'"
                    ))),
                    _ => Ok(()),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(
                http::header::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                value.parse().unwrap(),
            );
        }
        map
    }

    #[test]
    fn name_field_follows_the_spec_table() {
        assert_eq!(mcp_name_field("tools/call"), Some("name"));
        assert_eq!(mcp_name_field("prompts/get"), Some("name"));
        assert_eq!(mcp_name_field("resources/read"), Some("uri"));
        assert_eq!(mcp_name_field("tools/list"), None);
        assert_eq!(mcp_name_field("skills/get"), None);
    }

    #[test]
    fn decodes_the_spec_encoding_examples() {
        // basic/transports/streamable-http, "Encoding examples".
        assert_eq!(decode_header_value("us-west1").as_deref(), Some("us-west1"));
        assert_eq!(
            decode_header_value("=?base64?SGVsbG8sIOS4lueVjA==?=").as_deref(),
            Some("Hello, 世界")
        );
        assert_eq!(
            decode_header_value("=?base64?IHBhZGRlZCA=?=").as_deref(),
            Some(" padded ")
        );
        assert_eq!(
            decode_header_value("=?base64?bGluZTEKbGluZTI=?=").as_deref(),
            Some("line1\nline2")
        );
        assert_eq!(
            decode_header_value("=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?=").as_deref(),
            Some("=?base64?literal?=")
        );
    }

    #[test]
    fn rejects_malformed_sentinels_and_keeps_partial_ones_literal() {
        assert_eq!(decode_header_value("=?base64?SGVs!!!bG8=?="), None);
        // Unpadded and non-canonical Base64 never decodes.
        assert_eq!(decode_header_value("=?base64?SGVsbG8?="), None);
        assert_eq!(decode_header_value("=?base64?SGVsbG9=?="), None);
        // Not UTF-8.
        assert_eq!(decode_header_value("=?base64?/w==?="), None);
        // Without both markers it's a literal value.
        assert_eq!(
            decode_header_value("=?base64?SGVsbG8=").as_deref(),
            Some("=?base64?SGVsbG8=")
        );
    }

    #[test]
    fn status_mapping() {
        assert_eq!(status_for_error(-32601), StatusCode::NOT_FOUND);
        assert_eq!(status_for_error(-32021), StatusCode::BAD_REQUEST);
        assert_eq!(status_for_error(-32602), StatusCode::OK);
        assert_eq!(status_for_error(-32603), StatusCode::OK);
    }

    #[test]
    fn header_names_are_case_insensitive_and_values_trimmed() {
        let h = StandardHeaders::read(&headers(&[
            ("MCP-PROTOCOL-VERSION", "2026-07-28"),
            ("mcp-method", " tools/call\t"),
            ("Mcp-Name", "  get_pod  "),
        ]));
        assert_eq!(h.version.value(), Some("2026-07-28"));
        assert_eq!(h.method.value(), Some("tools/call"));
        assert!(h.check_present("2026-07-28", "tools/call").is_ok());
        assert!(h
            .check_required("tools/call", &json!({"name": "get_pod"}))
            .is_ok());
    }

    #[test]
    fn repeated_and_mismatched_headers_are_header_mismatch() {
        let h = StandardHeaders::read(&headers(&[
            ("mcp-protocol-version", "2026-07-28"),
            ("mcp-method", "tools/list"),
            ("mcp-method", "tools/call"),
        ]));
        let err = h.check_present("2026-07-28", "tools/list").unwrap_err();
        assert_eq!(err.code, JsonRpcError::HEADER_MISMATCH);
        assert!(err.message.contains("more than once"), "{}", err.message);

        let h = StandardHeaders::read(&headers(&[
            ("mcp-protocol-version", "2026-07-28"),
            ("mcp-method", "TOOLS/LIST"),
        ]));
        // Values are case-sensitive.
        assert_eq!(
            h.check_present("2026-07-28", "tools/list")
                .unwrap_err()
                .code,
            JsonRpcError::HEADER_MISMATCH
        );
    }

    #[test]
    fn mcp_name_rules() {
        let base = [
            ("mcp-protocol-version", "2026-07-28"),
            ("mcp-method", "resources/read"),
        ];
        let uri = json!({"uri": "k8s://default/pods/web"});
        // Missing while the body has the value.
        let h = StandardHeaders::read(&headers(&base));
        assert_eq!(
            h.check_required("resources/read", &uri).unwrap_err().code,
            JsonRpcError::HEADER_MISMATCH
        );
        // Missing with no body value: left to the handler.
        assert!(h.check_required("resources/read", &json!({})).is_ok());
        // Base64-encoded value that matches.
        let mut pairs = base.to_vec();
        pairs.push(("mcp-name", "=?base64?azhzOi8vZGVmYXVsdC9wb2RzL3dlYg==?="));
        let h = StandardHeaders::read(&headers(&pairs));
        assert!(h.check_required("resources/read", &uri).is_ok());
        // A different value.
        let mut pairs = base.to_vec();
        pairs.push(("mcp-name", "k8s://default/pods/other"));
        let h = StandardHeaders::read(&headers(&pairs));
        let err = h.check_required("resources/read", &uri).unwrap_err();
        assert_eq!(err.code, JsonRpcError::HEADER_MISMATCH);
        assert!(err.message.contains("Mcp-Name"), "{}", err.message);
        // A broken sentinel.
        let mut pairs = base.to_vec();
        pairs.push(("mcp-name", "=?base64?###?="));
        let h = StandardHeaders::read(&headers(&pairs));
        assert_eq!(
            h.check_required("resources/read", &uri).unwrap_err().code,
            JsonRpcError::HEADER_MISMATCH
        );
    }

    #[test]
    fn missing_version_and_method_headers() {
        let h = StandardHeaders::read(&headers(&[("mcp-method", "tools/list")]));
        let err = h.check_required("tools/list", &json!({})).unwrap_err();
        assert!(
            err.message.contains("MCP-Protocol-Version"),
            "{}",
            err.message
        );
        let h = StandardHeaders::read(&headers(&[("mcp-protocol-version", "2026-07-28")]));
        let err = h.check_required("tools/list", &json!({})).unwrap_err();
        assert!(err.message.contains("Mcp-Method"), "{}", err.message);
    }

    #[test]
    fn non_ascii_header_values_are_invalid() {
        let mut map = HeaderMap::new();
        map.insert(
            MCP_METHOD_HEADER,
            http::HeaderValue::from_bytes(b"tools/l\xffst").unwrap(),
        );
        let h = StandardHeaders::read(&map);
        assert_eq!(h.method, Header::Invalid);
        let err = h.check_present("2026-07-28", "tools/list").unwrap_err();
        assert!(
            err.message.contains("invalid characters"),
            "{}",
            err.message
        );
    }
}
