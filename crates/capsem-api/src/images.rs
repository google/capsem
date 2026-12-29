//! The image catalog as the service offers it, and pulls ahead of a create.

use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::RegistryAccess;

/// Whole image-pull operation: catalog resolution, image and published rootfs.
/// Each registry stage can take five minutes; clients allow gateway headroom.
pub const IMAGE_PULL_TIMEOUT_SECS: u64 = 15 * 60;

/// The part of a create or start that may be spent downloading: the image and
/// its published root filesystem, five minutes each. The time a workload gets
/// to become ready starts only after it.
pub const IMAGE_DOWNLOAD_TIMEOUT_SECS: u64 = 10 * 60;

/// HTTP budget for image pulls, including the gateway's ordinary request budget.
pub const IMAGE_PULL_REQUEST_TIMEOUT_MS: u64 = (IMAGE_PULL_TIMEOUT_SECS + 120) * 1000;

/// The exact selected catalog pin the Info panel is displaying.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, IntoParams, ToSchema)]
pub struct ImageInventoryQuery {
    pub image: String,
}

/// On-demand evidence, separate from the frequently polled image catalog.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, ToSchema)]
pub struct ImageInventoryResponse {
    pub image: String,
    pub architecture: String,
    /// Absent only when the selected catalog version declares no inventory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_reference: Option<String>,
    /// Failed or invalid artifacts are HTTP errors, never a fabricated empty list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inventory: Option<ImagePackageInventory>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, ToSchema)]
pub struct ImagePackageInventory {
    pub schema: String,
    /// Exact native-platform image manifest, which may differ from the catalog index.
    pub subject: String,
    pub architecture: String,
    pub packages: Vec<ImagePackage>,
    pub tools: Vec<ImageTool>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, ToSchema)]
pub struct ImagePackage {
    pub name: String,
    pub version: String,
    pub architecture: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, ToSchema)]
pub struct ImageTool {
    pub name: String,
    pub version: String,
}

/// `GET /images`: the catalog entries the current image policy permits.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, ToSchema)]
pub struct ImageListResponse {
    /// The catalog version listed; absent when the policy turns the catalog
    /// off or no catalog could ever be read, and then `images` is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog: Option<CatalogInfo>,
    /// Entries in name order.
    pub images: Vec<ImageInfo>,
}

/// One catalog version, identified by its manifest digest.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, ToSchema)]
pub struct CatalogInfo {
    /// The reference the catalog was read from, usually a moving channel tag.
    pub reference: String,
    /// The catalog version's manifest digest.
    pub digest: String,
    /// `stable` or `nightly`.
    pub channel: String,
    /// When the publishing workflow wrote this version, as it recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_at: Option<String>,
}

/// One catalog entry.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, ToSchema)]
pub struct ImageInfo {
    /// The catalog name, as `capsem create --image` and `POST /images/pull` take it.
    pub name: String,
    pub description: String,
    /// Every architecture some version is built for (`arm64`, `amd64`).
    pub architectures: Vec<String>,
    /// The newest version this host can run, as `repository@digest`; absent
    /// when no version is built for this host's architecture and runtime.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    pub cached: ImageCacheState,
    /// A verified retained earlier compatible catalog version, only while the
    /// selected version is known missing or partial. Absent for first download,
    /// unknown observations, or an already-ready selected version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_image: Option<String>,
    /// Canonical metadata for this selected immutable image; absent on older services.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<ImageApp>,
    /// The image's declared interface. Older catalogs may omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<ImageSurface>,
    /// Active request-owned preparation progress; absent once the request ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<ImageDownloadProgress>,
}

/// Application identity and evidence captured from one catalog version.
/// Descriptive metadata grants no execution, network or filesystem authority.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, ToSchema)]
pub struct ImageApp {
    pub catalog_name: String,
    pub image: String,
    pub display_name: String,
    pub description: String,
    pub architecture: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Descriptive capabilities are independent of the execution surface.
    #[serde(default)]
    pub interfaces: Vec<ImageInterface>,
    /// Only actually published artifact references for this version/platform.
    #[serde(default)]
    pub evidence: Vec<ImageEvidence>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImageInterface {
    Terminal,
    Graphical,
    Web,
    Api,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, ToSchema)]
pub struct ImageEvidence {
    pub kind: ImageEvidenceKind,
    /// Immutable registry reference. A reference is not a browser download URL.
    pub reference: String,
    pub media_type: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImageEvidenceKind {
    Obom,
    Sbom,
    Abom,
    PackageInventory,
}

/// Bytes made available by an app download, including verified cache reuse.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, ToSchema)]
pub struct ImageDownloadProgress {
    pub phase: ImageDownloadPhase,
    pub completed_bytes: u64,
    /// Absent until every required transfer size is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImageDownloadPhase {
    Preparing,
    Downloading,
    Verifying,
}

/// How a catalog application presents itself to the user.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImageSurface {
    Terminal,
    Xpra,
}

/// The service cache owner's current observation of the selected image's
/// local bytes. This does not grant execution or describe registry freshness.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImageCacheState {
    /// The owner has no current proof, including startup or invalidation.
    Unknown,
    /// No complete retained image receipt is present.
    Missing,
    /// Retained image metadata or bytes are incomplete or known invalid.
    Partial,
    /// The owner verified all required local bytes for the retained image.
    Ready,
}

/// `GET /images` query.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ImageListQuery {
    /// Read the catalog from its registry now instead of from the copy the
    /// service keeps for up to 30 minutes.
    #[serde(default)]
    pub refresh: bool,
}

/// Catalog freshness for a prefetch. Operator update discovery requires a
/// current catalog rather than the last successful observation.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ImagePullQuery {
    #[serde(default)]
    pub refresh: Option<bool>,
}

/// `POST /images/pull`: fetch an image into the host cache ahead of a create.
/// `Debug` redacts registry access the way [`RegistryAccess`] does.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, ToSchema)]
pub struct ImagePullRequest {
    /// A catalog name, `docker://IMAGE`, or a registry-qualified
    /// `registry/repository:tag` or `@sha256:` reference.
    pub image: String,
    /// Access to a private registry, used for this pull only and never stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry: Option<RegistryAccess>,
}

/// A pulled and admitted image.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, ToSchema)]
pub struct ImagePullResponse {
    /// The image as requested.
    pub image: String,
    /// What the request resolved to, as `repository@digest`: the pin a
    /// session records, never a tag.
    pub resolved: String,
    /// The platform manifest pulled for this host.
    pub digest: String,
    /// Software version from the catalog entry for the resolved pin, if declared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_version: Option<String>,
}

#[cfg(test)]
mod tests;
