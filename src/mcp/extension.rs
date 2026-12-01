//! MCP extensions: optional protocol additions (`io.modelcontextprotocol/skills`,
//! ...), declared under `capabilities.extensions` and served next to the core
//! methods.
//!
//! An [`Extension`] declares itself (identifier and settings), lists the
//! resources it adds to `resources/list`, and handles its requests: its own
//! methods (`skills/list`) and core requests for resources it owns (a
//! `resources/read` of a `skill://` URI). A server keeps its extensions in an
//! [`Extensions`] list, declares them in its [`ServerCapabilities`] with
//! [`Extensions::declare`], and offers every request it doesn't serve itself
//! to [`Extensions::handle`]. The result goes through the same revision
//! envelope as a core result, so an extension only returns the result object
//! and its caching hints. [`crate::skills::SkillRegistry`] is one.
//!
//! Extensions are part of the protocol from revision 2026-07-28. The
//! `mcp-k8s` binary serves them on that revision only, so its 2025-11-25
//! `initialize` result stays as it was; an embedder can also route
//! 2025-11-25 requests to them (with [`ExtensionRequest::meta`] `None`).
//!
//! ```
//! use futures::future::BoxFuture;
//! use mcp_k8s::mcp::extension::{Extension, ExtensionRequest, Extensions};
//! use mcp_k8s::mcp::revision::{CacheHint, MethodResult, ServerCapabilities};
//! use mcp_k8s::mcp::JsonRpcError;
//! use serde_json::json;
//!
//! struct Greetings;
//!
//! impl Extension for Greetings {
//!     fn id(&self) -> &str {
//!         "com.example/greetings"
//!     }
//!
//!     fn handle<'a>(
//!         &'a self,
//!         request: ExtensionRequest<'a>,
//!     ) -> BoxFuture<'a, Option<Result<MethodResult, JsonRpcError>>> {
//!         Box::pin(async move {
//!             match request.method {
//!                 "greetings/list" => Some(Ok(MethodResult::cacheable(
//!                     json!({"greetings": ["hello"]}),
//!                     CacheHint::public(60_000),
//!                 ))),
//!                 _ => None,
//!             }
//!         })
//!     }
//! }
//!
//! # tokio_test::block_on(async {
//! let extensions = Extensions::new().with(Greetings);
//! let caps = extensions.declare(ServerCapabilities::new().with("tools", json!({})));
//! assert!(caps.extensions().contains_key("com.example/greetings"));
//!
//! let params = json!({});
//! let handled = extensions
//!     .handle(ExtensionRequest::new("greetings/list", &params, None))
//!     .await;
//! assert!(matches!(handled, Some(Ok(_))));
//! # });
//! ```

use std::sync::Arc;

use futures::future::BoxFuture;
use serde_json::Value;

use crate::mcp::protocol::JsonRpcError;
use crate::mcp::revision::{MethodResult, RequestMeta, ServerCapabilities};

/// A request offered to an extension.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct ExtensionRequest<'a> {
    /// The JSON-RPC method.
    pub method: &'a str,
    /// The JSON-RPC params (`Value::Null` when absent).
    pub params: &'a Value,
    /// The request's `_meta` on 2026-07-28 (client capabilities and info for
    /// this request); `None` on 2025-11-25.
    pub meta: Option<&'a RequestMeta>,
}

impl<'a> ExtensionRequest<'a> {
    /// A request for `method` with `params`, and its 2026-07-28 `_meta` if
    /// any.
    pub fn new(method: &'a str, params: &'a Value, meta: Option<&'a RequestMeta>) -> Self {
        Self {
            method,
            params,
            meta,
        }
    }

    /// `params.uri` as a string, for requests about a resource.
    pub fn uri(&self) -> Option<&'a str> {
        self.params.get("uri").and_then(Value::as_str)
    }
}

/// An MCP extension a server serves.
pub trait Extension: Send + Sync {
    /// The extension identifier, e.g. `io.modelcontextprotocol/skills`.
    fn id(&self) -> &str;

    /// The settings object declared under `capabilities.extensions[id]`.
    /// Defaults to `{}` (supported, no settings).
    fn settings(&self) -> Value {
        Value::Object(Default::default())
    }

    /// Resources this extension adds to `resources/list` (`Resource`
    /// objects), e.g. the Skills extension's `SKILL.md` files. Defaults to
    /// none.
    fn resources(&self) -> Vec<Value> {
        Vec::new()
    }

    /// Handle `request` if this extension serves it, or return `None` to
    /// pass it on. Errors are JSON-RPC errors, e.g.
    /// [`JsonRpcError::resource_not_found`] for an unknown URI the extension
    /// owns.
    fn handle<'a>(
        &'a self,
        request: ExtensionRequest<'a>,
    ) -> BoxFuture<'a, Option<Result<MethodResult, JsonRpcError>>>;
}

/// The extensions a server serves, in the order requests are offered to
/// them.
#[derive(Clone, Default)]
pub struct Extensions {
    list: Vec<Arc<dyn Extension>>,
}

impl Extensions {
    /// No extensions.
    pub fn new() -> Self {
        Self::default()
    }

    /// The same list with `extension` appended.
    pub fn with(mut self, extension: impl Extension + 'static) -> Self {
        self.list.push(Arc::new(extension));
        self
    }

    /// The same list with a shared `extension` appended.
    pub fn with_shared(mut self, extension: Arc<dyn Extension>) -> Self {
        self.list.push(extension);
        self
    }

    /// Whether the list is empty.
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Every extension's [`Extension::resources`], in order.
    pub fn resources(&self) -> Vec<Value> {
        self.list.iter().flat_map(|ext| ext.resources()).collect()
    }

    /// `capabilities` with every extension declared.
    pub fn declare(&self, capabilities: ServerCapabilities) -> ServerCapabilities {
        self.list.iter().fold(capabilities, |caps, ext| {
            caps.with_extension(ext.id(), ext.settings())
        })
    }

    /// Offer `request` to each extension in turn; the first that handles it
    /// answers. `None` if none does.
    pub async fn handle(
        &self,
        request: ExtensionRequest<'_>,
    ) -> Option<Result<MethodResult, JsonRpcError>> {
        for extension in &self.list {
            if let Some(handled) = extension.handle(request).await {
                return Some(handled);
            }
        }
        None
    }
}

impl std::fmt::Debug for Extensions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.list.iter().map(|ext| ext.id().to_string()))
            .finish()
    }
}
