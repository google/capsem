//! Links to open in the page (`--connect <vm_id>`, from the tray or CLI).
//!
//! The page asks for them once it can act on them. Until then they wait here,
//! so how long the page takes to load does not matter.

use std::sync::Mutex;

use serde_json::json;

/// What the page is handed.
pub type Link = serde_json::Value;

/// `None` once the page has asked: links then go straight to it.
pub struct DeepLinks(Mutex<Option<Vec<Link>>>);

impl Default for DeepLinks {
    fn default() -> Self {
        Self(Mutex::new(Some(Vec::new())))
    }
}

impl DeepLinks {
    /// Keep `link` for the page, or return it if the page can take it now.
    pub fn hold(&self, link: Link) -> Option<Link> {
        match self.0.lock().unwrap().as_mut() {
            Some(waiting) => {
                waiting.push(link);
                None
            }
            None => Some(link),
        }
    }

    /// The page is ready: everything that waited for it, oldest first.
    pub fn take(&self) -> Vec<Link> {
        self.0.lock().unwrap().take().unwrap_or_default()
    }
}

#[tauri::command]
pub fn take_deep_links(links: tauri::State<'_, DeepLinks>) -> Vec<Link> {
    links.take()
}

pub(crate) fn parse_flag(args: &[String], flag: &str) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == flag && i + 1 < args.len() {
            return Some(args[i + 1].clone());
        }
        i += 1;
    }
    None
}

pub(crate) fn parse_connect_arg(args: &[String]) -> Option<String> {
    parse_flag(args, "--connect")
}

pub(crate) fn parse_action_arg(args: &[String]) -> Option<String> {
    parse_flag(args, "--action")
}

/// Build the deep-link payload as a JSON value.
///
/// AB-003: the previous implementation hand-escaped only single quotes and
/// interpolated `vm_id` / `action` directly into a single-quoted JS string
/// literal. A backslash, newline, or `'); ...; //` payload broke out of the
/// literal and ran as code in a webview that holds the gateway token --
/// effective full local capsem control. JSON is a strict subset of valid JS
/// for object/string literals, so embedding `serde_json::Value` output is
/// safe by construction: every `"`, `\`, control char, and high-bit code
/// point gets the proper escape.
pub(crate) fn build_deep_link_payload(vm_id: &str, action: Option<&str>) -> Link {
    match action {
        Some(a) => json!({ "connect": vm_id, "action": a }),
        None => json!({ "connect": vm_id }),
    }
}

/// The link these arguments ask for. Only `new` makes sense without a session.
pub(crate) fn deep_link_from_args(args: &[String]) -> Option<Link> {
    let action = parse_action_arg(args);
    match parse_connect_arg(args) {
        Some(id) => Some(build_deep_link_payload(&id, action.as_deref())),
        None if action.as_deref() == Some("new") => Some(json!({ "action": "new" })),
        None => None,
    }
}

/// Build the JS one-liner that hands `payload` to the page. See [`build_deep_link_payload`] for the safety
/// rationale.
pub(crate) fn build_deep_link_script(payload: &Link) -> String {
    format!("if (window.__capsemDeepLink) {{ window.__capsemDeepLink({payload}) }}")
}
