//! Links to open in the page (`--connect <vm_id>`, from the tray or CLI).
//!
//! The page asks for them once it can act on them. Until then they wait here,
//! so how long the page takes to load does not matter.

use std::sync::Mutex;

use serde_json::Value;

/// `None` once the page has asked: links then go straight to it.
pub struct DeepLinks(Mutex<Option<Vec<Value>>>);

impl Default for DeepLinks {
    fn default() -> Self {
        Self(Mutex::new(Some(Vec::new())))
    }
}

impl DeepLinks {
    /// Keep `link` for the page, or return it if the page can take it now.
    pub fn hold(&self, link: Value) -> Option<Value> {
        match self.0.lock().unwrap().as_mut() {
            Some(waiting) => {
                waiting.push(link);
                None
            }
            None => Some(link),
        }
    }

    /// The page is ready: everything that waited for it, oldest first.
    pub fn take(&self) -> Vec<Value> {
        self.0.lock().unwrap().take().unwrap_or_default()
    }
}

#[tauri::command]
pub fn take_deep_links(links: tauri::State<'_, DeepLinks>) -> Vec<Value> {
    links.take()
}
