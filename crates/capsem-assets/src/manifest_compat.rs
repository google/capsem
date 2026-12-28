//! Manifest hash extraction logic shared between build.rs and runtime.
//!
//! Supports v2 manifest format:
//! ```json
//! {"format": 2, "refresh_policy": "24h", "assets": {"current": "...", "releases": {"...": {"arches": {"arm64": {"vmlinuz": {"hash": "...", "size": 0}}}}}}}
//! ```

use std::collections::HashMap;

/// Extract asset hashes from a manifest JSON Value for a given architecture.
///
/// Returns a map of logical asset name to BLAKE3 hash string.
///
/// v2 format: `assets.releases[current].arches[arch_key]` -> map of name -> {hash, size}
pub fn extract_hashes(manifest: &serde_json::Value, _version: &str, arch_key: &str) -> HashMap<String, String> {
    let mut hashes = HashMap::new();

    // v2 format: assets.releases[current].arches[arch_key]
    if let Some(assets_section) = manifest.get("assets") {
        let current = assets_section.get("current").and_then(|c| c.as_str()).unwrap_or("");
        if let Some(release) = assets_section.get("releases").and_then(|r| r.get(current)) {
            if let Some(arch_assets) = release.get("arches").and_then(|a| a.get(arch_key)) {
                if let Some(obj) = arch_assets.as_object() {
                    for (name, entry) in obj {
                        if let Some(hash) = entry.get("hash").and_then(|h| h.as_str()) {
                            hashes.insert(name.clone(), hash.to_string());
                        }
                    }
                }
            }
        }
    }

    hashes
}

/// Map a Rust target architecture string to the manifest arch key.
pub fn target_arch_to_key(target_arch: &str) -> &str {
    match target_arch {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        _ => "arm64",
    }
}

#[cfg(test)]
mod tests;
