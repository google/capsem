//! Sibling case modules of `mitm_integration.rs`. Each reaches the shared
//! fixtures (`make_proxy_config*`, `spawn_proxy`, `spawn_fake_upstream`,
//! `read_http11_request`) through `super::*`.
use super::*;

mod approval_fixture;
mod content_filters;
mod credential_scope;
mod deadlines;
mod host_normalization;
mod http_approval_drain;
mod http_framing;
mod internal_mcp_approval;
mod mcp_gateway_route;
mod mcp_over_http;
mod mcp_response_approval;
mod request_body_rules;
mod request_path_rules;
mod resolved_upstream;
mod response_status_rules;
mod semantic_body;
mod websocket_policy;
