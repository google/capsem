//! Where a release manifest's artifact reference points.

use anyhow::{bail, ensure, Context, Result};
use reqwest::Url;

/// Resolve a release-graph artifact reference against the manifest it came
/// from. A manifest fetched over the network may never name a local file: its
/// author would choose what this machine reads.
pub fn resolve_release_channel_artifact_url(channel_source: &str, artifact: &str) -> Result<String> {
    let artifact = artifact.trim();
    ensure!(!artifact.is_empty(), "release channel artifact URL is empty");
    let base = Url::parse(channel_source).with_context(|| format!("parse release channel URL {channel_source}"))?;
    let resolved = if artifact.starts_with('/') {
        site_root_relative(base.clone(), artifact)
    } else {
        // An absolute reference replaces the base; anything else is relative
        // to the manifest.
        base.join(artifact)
            .with_context(|| format!("resolve release channel artifact {artifact} against {channel_source}"))?
    };
    match resolved.scheme() {
        "http" | "https" => {}
        "file" if base.scheme() == "file" => {}
        "file" => bail!("remote release channel cannot reference file:// artifact {artifact}"),
        scheme => bail!("unsupported release channel artifact scheme {scheme}: {artifact}"),
    }
    Ok(resolved.to_string())
}

/// A generated channel is a website: the manifest sits at
/// `<root>/assets/<channel>/manifest.json` and its artifacts are recorded as
/// `/runtime/...`.
///
/// Over http(s) the site root is the origin, so replacing the path is exactly
/// right. A `file://` channel is that same tree on disk, and its root is the
/// dist directory rather than the filesystem root -- so `set_path` alone sent
/// every local hydration to `/runtime/...` and failed with ENOENT.
fn site_root_relative(mut root: Url, artifact: &str) -> Url {
    let dist = match root.path().rfind("/assets/") {
        Some(end) if root.scheme() == "file" => root.path()[..end].to_owned(),
        _ => String::new(),
    };
    root.set_path(&format!("{dist}{artifact}"));
    root.set_query(None);
    root.set_fragment(None);
    root
}

#[cfg(test)]
mod tests;
