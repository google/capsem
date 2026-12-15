use std::{
    collections::BTreeMap,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use capsem_crypto::Sha256;
use futures::{stream, StreamExt, TryStreamExt};
use oci_client::{
    client::{Certificate, CertificateEncoding, ClientConfig, ClientProtocol},
    manifest::*,
    secrets::RegistryAuth,
    Client, Reference, RegistryOperation,
};
use serde_json::json;
use tokio::io::AsyncWriteExt;

use super::receipts::{BlobKind, BlobRef, CacheReceipt, RootReceipt};
use super::{
    cache::BlobCache,
    catalog::{Catalog, CATALOG_MEDIA_TYPE, IMAGE_VERSIONS_MEDIA_TYPE},
    digest_hex, image_reference,
    selector::Digest as ContentDigest,
    verify_platform, CacheIdentity, ImageReference, METADATA_LIMIT, PULL_TIMEOUT, RUNTIME_CONTRACT,
};

const LAYER_LIMIT: u64 = 2 * 1024 * 1024 * 1024;
const IMAGE_LIMIT: u64 = 4 * 1024 * 1024 * 1024;
const CATALOG_LIMIT: u64 = 1024 * 1024;

struct VerifiedCatalog {
    digest: ContentDigest,
    document: Vec<u8>,
    image_versions: Option<Vec<u8>>,
}

pub(super) fn validate_architecture(architecture: &str) -> Result<()> {
    ensure!(
        matches!(architecture, "arm64" | "amd64"),
        "unsupported container architecture"
    );
    Ok(())
}

mod inventory;
mod metadata;
mod offline;
pub use inventory::{InventoryPackage, InventoryTool, PackageInventory};
mod owner;
mod readiness;
mod reconcile;

#[derive(Clone, Copy)]
enum BlobUse {
    Private,
    PublishedRoot,
    CacheOnly,
    PublishedRootCacheOnly,
}
/// The CI-produced filesystem artifact and its sole layer use the same type.
pub const ROOTFS_MEDIA_TYPE: &str = "application/vnd.capsem.rootfs.erofs.v2";

/// Verified, opaque read-only filesystem bytes. Its staging link may retain
/// an immutable cache generation; dropping the layout reclaims only the link.
pub struct RootfsLayout {
    directory: tempfile::TempDir,
    digest: ContentDigest,
    integrity: String,
    receipt: RootReceipt,
}

impl RootfsLayout {
    /// A private link keeps the verified bytes alive; the host never unpacks them.
    pub fn path(&self) -> PathBuf {
        self.directory
            .path()
            .join(self.digest.as_str().trim_start_matches("sha256:"))
    }

    pub fn digest(&self) -> &ContentDigest {
        &self.digest
    }

    pub fn integrity(&self) -> &str {
        &self.integrity
    }
}

/// A disposable OCI layout. Keeping this value alive keeps its files alive.
pub struct ImageLayout {
    directory: tempfile::TempDir,
    /// Digest of the original platform manifest, before OCI media normalization.
    pub source_digest: String,
    /// Digest of what the reference resolved to: the multi-platform index
    /// when the registry served one (the identity catalogs and pinned
    /// references name), otherwise the platform manifest itself.
    pub image_digest: String,
    files: Vec<PathBuf>,
    cache_identity: CacheIdentity,
    materialization: CacheReceipt,
    /// Protect cache dependencies while the caller stages this layout.
    _permit: Option<super::cache::MaterializationLease>,
}

impl ImageLayout {
    pub fn path(&self) -> &Path {
        self.directory.path()
    }
    /// Relative paths; all blob names have been validated as SHA-256 digests.
    pub fn files(&self) -> &[PathBuf] {
        &self.files
    }

    /// The actual immutable image identity, even when a moving tag was requested.
    pub fn cache_identity(&self) -> &CacheIdentity {
        &self.cache_identity
    }
}

/// Descriptor-bounded materialization progress, without registry credentials.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlobProgress {
    pub digest: String,
    /// Bytes written or reused from a verified cache hit.
    pub completed_bytes: u64,
    pub total_bytes: u64,
    /// True only after integrity verification and cache publication/reuse.
    pub verified: bool,
}

/// Request-scoped observer. It must return promptly and never perform I/O.
pub type ProgressObserver = Arc<dyn Fn(BlobProgress) + Send + Sync>;

/// Registry transport remains on the host; no registry credentials enter a VM.
pub struct Puller {
    registry: Client,
    http: reqwest::Client,
    authentication: RegistryAuth,
    architecture: String,
    scheme: &'static str,
    cache: Option<BlobCache>,
    progress: Option<ProgressObserver>,
}

impl Puller {
    pub fn with_progress(mut self, observer: ProgressObserver) -> Self {
        self.progress = Some(observer);
        self
    }

    fn report_progress(&self, descriptor: &OciDescriptor, completed_bytes: u64, verified: bool) {
        if let Some(observer) = &self.progress {
            observer(BlobProgress {
                digest: descriptor.digest.clone(),
                completed_bytes,
                total_bytes: descriptor.size as u64,
                verified,
            });
        }
    }

    pub fn new(architecture: &str, authentication: RegistryAuth) -> Result<Self> {
        Self::new_with_root_certificate(architecture, authentication, None)
    }

    pub fn new_with_root_certificate(
        architecture: &str,
        authentication: RegistryAuth,
        certificate: Option<&[u8]>,
    ) -> Result<Self> {
        let mut puller = Self::configured(architecture, authentication, ClientProtocol::Https, certificate)?;
        puller.cache = Some(BlobCache::installed()?);
        Ok(puller)
    }

    fn configured(
        architecture: &str,
        authentication: RegistryAuth,
        protocol: ClientProtocol,
        certificate: Option<&[u8]>,
    ) -> Result<Self> {
        validate_architecture(architecture)?;
        let secure = matches!(protocol, ClientProtocol::Https);
        let roots = certificate
            .map(reqwest::Certificate::from_pem_bundle)
            .transpose()?
            .unwrap_or_default();
        ensure!(
            certificate.is_none() || !roots.is_empty(),
            "registry CA file contains no certificates"
        );
        let registry = Client::try_from(ClientConfig {
            protocol,
            read_timeout: Some(Duration::from_secs(30)),
            connect_timeout: Some(Duration::from_secs(10)),
            extra_root_certificates: certificate
                .map(|pem| {
                    vec![Certificate {
                        encoding: CertificateEncoding::Pem,
                        data: pem.to_vec(),
                    }]
                })
                .unwrap_or_default(),
            ..ClientConfig::default()
        })?;
        let mut http = reqwest::Client::builder()
            .https_only(secure)
            .timeout(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(10));
        for root in roots {
            http = http.add_root_certificate(root);
        }
        let http = http.build()?;
        Ok(Self {
            registry,
            http,
            authentication,
            architecture: architecture.into(),
            scheme: if secure { "https" } else { "http" },
            cache: None,
            progress: None,
        })
    }

    pub async fn pull(&self, reference: &str, parent: &Path) -> Result<ImageLayout> {
        tokio::time::timeout(PULL_TIMEOUT, self.pull_inner(reference, parent, false))
            .await
            .context("OCI pull exceeded five minutes")?
    }

    fn resolved_cache_identity(&self, reference: &Reference, digest: &str) -> Result<CacheIdentity> {
        CacheIdentity::from_resolved(
            ImageReference::try_from(reference)?.resolve(ContentDigest::parse(digest)?)?,
            &self.architecture,
            RUNTIME_CONTRACT,
        )
    }

    /// Fetch and validate the image catalog at `reference`, usually
    /// `ghcr.io/google/capsem/catalog:<channel>`. The manifest is re-read on
    /// every call because the channel tag moves; the returned digest names
    /// this catalog version. The layer is verified against its descriptor and
    /// shares the image blob cache. `parent` holds the disposable staging.
    pub async fn fetch_catalog(&self, reference: &str, parent: &Path) -> Result<(ContentDigest, Catalog)> {
        tokio::time::timeout(PULL_TIMEOUT, self.fetch_catalog_inner(reference, parent))
            .await
            .context("catalog fetch exceeded five minutes")?
    }

    /// Read the chosen catalog through the same authenticated, bounded OCI
    /// transport and verified blob cache as the image catalog. Refreshes
    /// request the reference selected by source policy, including its digest
    /// for MCP catalogs.
    pub async fn fetch_environment_catalog(
        &self,
        source: &crate::catalogs::ValidatedCatalogSource,
        parent: &Path,
    ) -> Result<crate::catalogs::CatalogArtifact> {
        let artifact = tokio::time::timeout(
            PULL_TIMEOUT,
            self.fetch_catalog_artifact(
                source.reference(),
                crate::catalogs::catalog_media_type(source.kind()),
                parent,
                false,
            ),
        )
        .await
        .context("environment catalog fetch exceeded five minutes")??;
        Ok(crate::catalogs::CatalogArtifact::new(
            source.kind(),
            artifact.digest,
            artifact.document,
        ))
    }

    /// Fetch a catalog-pinned filesystem attached to the selected platform
    /// image. The caller supplies that image's verified original manifest
    /// digest, rather than its multi-platform index or normalized layout.
    pub async fn fetch_rootfs(&self, reference: &str, subject: &ContentDigest, parent: &Path) -> Result<RootfsLayout> {
        tokio::time::timeout(PULL_TIMEOUT, self.fetch_rootfs_inner(reference, subject, parent, false))
            .await
            .context("rootfs fetch exceeded five minutes")?
    }

    async fn fetch_rootfs_inner(
        &self,
        reference: &str,
        expected_subject: &ContentDigest,
        parent: &Path,
        cache_only: bool,
    ) -> Result<RootfsLayout> {
        let reference = image_reference(reference)?;
        ensure!(reference.digest().is_some(), "rootfs artifact must be pinned by digest");
        if let Some(cache) = &self.cache {
            cache.prepare().await?;
        }
        let token = if cache_only {
            None
        } else {
            self.registry
                .auth(&reference, &self.authentication, RegistryOperation::Pull)
                .await?
        };
        let bytes = if cache_only {
            self.cached_manifest(&reference).await?
        } else {
            self.manifest(&reference, token.as_deref()).await?
        };
        let manifest: OciImageManifest = serde_json::from_slice(&bytes).context("expected rootfs artifact manifest")?;
        ensure!(
            manifest.schema_version == 2
                && manifest.media_type.as_deref() == Some(OCI_IMAGE_MEDIA_TYPE)
                && manifest.artifact_type.as_deref() == Some(ROOTFS_MEDIA_TYPE),
            "unsupported rootfs artifact schema or media type"
        );
        let subject = manifest.subject.context("rootfs artifact has no image subject")?;
        ensure!(
            matches!(
                subject.media_type.as_str(),
                OCI_IMAGE_MEDIA_TYPE | IMAGE_MANIFEST_MEDIA_TYPE
            ) && subject.size > 0
                && subject.size <= METADATA_LIMIT as i64
                && subject.urls.as_ref().is_none_or(Vec::is_empty)
                && subject.digest == expected_subject.as_str(),
            "rootfs artifact subject does not match the selected platform image"
        );
        ensure!(
            manifest.config.media_type == "application/vnd.oci.empty.v1+json"
                && manifest.config.size == 2
                && manifest.config.digest == sha256(b"{}")
                && manifest.config.urls.as_ref().is_none_or(Vec::is_empty),
            "rootfs artifact must have the empty OCI config"
        );
        let [layer] = manifest.layers.as_slice() else {
            anyhow::bail!("rootfs artifact must contain exactly one layer");
        };
        ensure!(
            layer.media_type == ROOTFS_MEDIA_TYPE
                && layer.size > 0
                && layer.size as u64 <= IMAGE_LIMIT
                && layer.urls.as_ref().is_none_or(Vec::is_empty),
            "unsupported rootfs layer media type, size or external URLs"
        );
        let integrity = manifest
            .annotations
            .as_ref()
            .and_then(|annotations| annotations.get("org.capsem.rootfs.blake3"))
            .context("rootfs artifact has no BLAKE3 integrity identity")?
            .clone();
        capsem_crypto::verify::blake3_digest(&integrity)?;
        let digest = ContentDigest::parse(&layer.digest)?;
        let directory = staging(parent).await?;
        let usage = if cache_only {
            BlobUse::PublishedRootCacheOnly
        } else {
            BlobUse::PublishedRoot
        };
        self.blob(&reference, layer, directory.path(), usage, Some(&integrity))
            .await?;
        if !cache_only {
            if let Some(cache) = &self.cache {
                cache
                    .for_repository(&reference)
                    .publish_metadata(&sha256(&bytes), &bytes)
                    .await?;
            }
        }
        Ok(RootfsLayout {
            receipt: RootReceipt {
                origin: reference.to_string(),
                subject: expected_subject.to_string(),
                subject_size: u64::try_from(subject.size)?,
                blobs: vec![
                    BlobRef::new(&sha256(&bytes), bytes.len() as u64, BlobKind::Metadata)?,
                    BlobRef::new(&layer.digest, u64::try_from(layer.size)?, BlobKind::ImmutableRoot)?,
                ],
            },
            directory,
            digest,
            integrity,
        })
    }

    async fn fetch_catalog_inner(&self, reference: &str, parent: &Path) -> Result<(ContentDigest, Catalog)> {
        let reference = image_reference(reference)?;
        let artifact = self
            .fetch_catalog_artifact(&reference, CATALOG_MEDIA_TYPE, parent, false)
            .await?;
        let mut catalog = Catalog::parse(&artifact.document)?;
        if let Some(versions) = artifact.image_versions {
            catalog = catalog.with_software_versions(&versions)?;
        }
        Ok((artifact.digest, catalog))
    }

    async fn fetch_catalog_artifact(
        &self,
        reference: &Reference,
        media_type: &str,
        parent: &Path,
        cache_only: bool,
    ) -> Result<VerifiedCatalog> {
        if let Some(cache) = &self.cache {
            cache.prepare().await?;
        }
        let bytes = if cache_only {
            self.cached_manifest(reference).await?
        } else {
            let token = self
                .registry
                .auth(reference, &self.authentication, RegistryOperation::Pull)
                .await?;
            self.manifest(reference, token.as_deref()).await?
        };
        let identity = ContentDigest::parse(&sha256(&bytes))?;
        let manifest: OciImageManifest =
            serde_json::from_slice(&bytes).context("catalog must be a single OCI artifact manifest")?;
        ensure!(manifest.schema_version == 2, "unsupported catalog manifest schema");
        let [layer] = manifest.layers.as_slice() else {
            anyhow::bail!(
                "catalog manifest must have exactly one layer, found {}",
                manifest.layers.len()
            );
        };
        ensure!(
            layer.media_type == media_type,
            "catalog layer media type is {:?}, expected {media_type}",
            layer.media_type
        );
        let directory = staging(parent).await?;
        let usage = if cache_only {
            BlobUse::CacheOnly
        } else {
            BlobUse::Private
        };
        let document = self.catalog_blob(reference, layer, directory.path(), usage).await?;
        let image_versions =
            if media_type == CATALOG_MEDIA_TYPE && manifest.config.media_type == IMAGE_VERSIONS_MEDIA_TYPE {
                Some(
                    self.catalog_blob(reference, &manifest.config, directory.path(), usage)
                        .await?,
                )
            } else {
                None
            };
        if !cache_only {
            if let Some(cache) = &self.cache {
                cache
                    .for_repository(reference)
                    .publish_metadata(identity.as_str(), &bytes)
                    .await?;
            }
        }
        Ok(VerifiedCatalog {
            digest: identity,
            document,
            image_versions,
        })
    }

    async fn catalog_blob(
        &self,
        reference: &Reference,
        descriptor: &OciDescriptor,
        directory: &Path,
        usage: BlobUse,
    ) -> Result<Vec<u8>> {
        ensure!(
            descriptor.size > 0 && descriptor.size as u64 <= CATALOG_LIMIT,
            "catalog blob size {} is outside the 1 MiB limit",
            descriptor.size
        );
        ensure!(
            descriptor.urls.as_ref().is_none_or(Vec::is_empty),
            "external catalog URLs are unsupported"
        );
        self.blob(reference, descriptor, directory, usage, None).await?;
        Ok(tokio::fs::read(directory.join(digest_hex(&descriptor.digest)?)).await?)
    }

    async fn pull_inner(&self, reference: &str, parent: &Path, cache_only: bool) -> Result<ImageLayout> {
        let reference = image_reference(reference)?;
        if let Some(cache) = &self.cache {
            cache.prepare().await?;
        }
        let mut permit = match (&self.cache, reference.digest()) {
            (Some(cache), Some(digest)) => Some(
                cache
                    .materialization_lease(&self.resolved_cache_identity(&reference, digest)?.key())
                    .await?,
            ),
            _ => None,
        };
        let token = if cache_only {
            None
        } else {
            self.registry
                .auth(&reference, &self.authentication, RegistryOperation::Pull)
                .await?
        };
        let first = if cache_only {
            self.cached_manifest(&reference).await?
        } else {
            self.manifest(&reference, token.as_deref()).await?
        };
        let image_digest = sha256(&first);
        let cache_identity = self.resolved_cache_identity(&reference, &image_digest)?;
        if permit.is_none() {
            if let Some(cache) = &self.cache {
                permit = Some(cache.materialization_lease(&cache_identity.key()).await?);
            }
        }
        let bytes = self
            .platform_manifest(&reference, &first, token.as_deref(), cache_only)
            .await?;
        let source_digest = sha256(&bytes);
        let mut manifest: OciImageManifest =
            serde_json::from_slice(&bytes).context("expected platform image manifest")?;
        validate_manifest(&mut manifest)?;
        let directory = staging(parent).await?;
        let blob_dir = directory.path().join("blobs/sha256");
        tokio::fs::create_dir_all(&blob_dir).await?;
        let usage = if cache_only {
            BlobUse::CacheOnly
        } else {
            BlobUse::Private
        };
        self.blob(&reference, &manifest.config, &blob_dir, usage, None).await?;
        let config = tokio::fs::read(blob_dir.join(digest_hex(&manifest.config.digest)?)).await?;
        verify_platform(&config, &self.architecture)?;
        // Deduplicate shared layer descriptors before concurrent, create-new writes.
        let layers: BTreeMap<_, _> = manifest
            .layers
            .iter()
            .map(|layer| (layer.digest.clone(), layer))
            .collect();
        let downloads: Vec<_> = layers
            .values()
            .map(|layer| self.blob(&reference, layer, &blob_dir, usage, None))
            .collect();
        stream::iter(downloads)
            .buffer_unordered(4)
            .try_collect::<Vec<_>>()
            .await?;
        let normalized = serde_json::to_vec(&manifest)?;
        let normalized_digest = sha256(&normalized);
        tokio::fs::write(blob_dir.join(digest_hex(&normalized_digest)?), &normalized).await?;
        let index = json!({"schemaVersion":2,"manifests":[{"mediaType":OCI_IMAGE_MEDIA_TYPE,"digest":normalized_digest,"size":normalized.len(),"annotations":{"org.opencontainers.image.ref.name":"image"}}]});
        tokio::fs::write(directory.path().join("index.json"), serde_json::to_vec(&index)?).await?;
        tokio::fs::write(
            directory.path().join("oci-layout"),
            br#"{"imageLayoutVersion":"1.0.0"}"#,
        )
        .await?;
        let mut files = vec![PathBuf::from("index.json"), PathBuf::from("oci-layout")];
        for digest in std::iter::once(&manifest.config.digest)
            .chain(layers.keys())
            .chain(std::iter::once(&normalized_digest))
        {
            files.push(PathBuf::from("blobs/sha256").join(digest_hex(digest)?));
        }
        let mut required = vec![BlobRef::new(&image_digest, first.len() as u64, BlobKind::Metadata)?];
        if image_digest != source_digest {
            required.push(BlobRef::new(&source_digest, bytes.len() as u64, BlobKind::Metadata)?);
        }
        for descriptor in std::iter::once(&manifest.config).chain(layers.values().copied()) {
            required.push(BlobRef::new(
                &descriptor.digest,
                u64::try_from(descriptor.size)?,
                BlobKind::Private,
            )?);
        }
        let materialization = CacheReceipt::new(
            cache_identity.clone(),
            &reference,
            ContentDigest::parse(&source_digest)?,
            required,
        )?;
        if let Some(cache) = &self.cache {
            let cache = cache.for_repository(&reference);
            if !cache_only {
                cache.publish_metadata(&source_digest, &bytes).await?;
                if image_digest != source_digest {
                    cache.publish_metadata(&image_digest, &first).await?;
                }
            }
            if !cache_only || cache.read_receipt(&cache_identity.key()).await?.is_none() {
                cache.publish_receipt(materialization.clone()).await?;
            }
        }
        Ok(ImageLayout {
            cache_identity,
            materialization,
            _permit: permit,
            directory,
            source_digest,
            image_digest,
            files,
        })
    }

    // oci-client owns distribution authentication and blob transport. Its raw
    // manifest helper buffers the body without a cap; use bounded HTTP here.
    async fn manifest(&self, reference: &Reference, token: Option<&str>) -> Result<Vec<u8>> {
        let selector = reference
            .digest()
            .or(reference.tag())
            .context("image needs a tag or digest")?;
        let url = format!(
            "{}://{}/v2/{}/manifests/{selector}",
            self.scheme,
            reference.resolve_registry(),
            reference.repository()
        );
        let mut request = self.http.get(url).header(
            "Accept",
            [
                OCI_IMAGE_INDEX_MEDIA_TYPE,
                OCI_IMAGE_MEDIA_TYPE,
                IMAGE_MANIFEST_LIST_MEDIA_TYPE,
                IMAGE_MANIFEST_MEDIA_TYPE,
            ]
            .join(", "),
        );
        if let Some(token) = token {
            request = request.bearer_auth(token);
        } else if let RegistryAuth::Basic(username, password) = &self.authentication {
            request = request.basic_auth(username, Some(password));
        }
        let response = request.send().await?.error_for_status()?;
        ensure!(
            response
                .content_length()
                .is_none_or(|size| size <= METADATA_LIMIT as u64),
            "manifest size exceeds limit"
        );
        let header = response
            .headers()
            .get("docker-content-digest")
            .map(|v| v.to_str().map(str::to_owned))
            .transpose()?;
        let mut body = Vec::new();
        let mut chunks = response.bytes_stream();
        while let Some(chunk) = chunks.try_next().await? {
            ensure!(
                chunk.len() <= METADATA_LIMIT - body.len(),
                "manifest size exceeds limit"
            );
            body.extend_from_slice(&chunk);
        }
        let actual = sha256(&body);
        for expected in reference.digest().into_iter().chain(header.as_deref()) {
            digest_hex(expected)?;
            ensure!(actual == expected, "manifest digest mismatch");
        }
        Ok(body)
    }

    async fn blob(
        &self,
        reference: &Reference,
        descriptor: &OciDescriptor,
        directory: &Path,
        usage: BlobUse,
        integrity: Option<&str>,
    ) -> Result<()> {
        let destination = directory.join(digest_hex(&descriptor.digest)?);
        self.report_progress(descriptor, 0, false);
        let cache = self.cache.as_ref().map(|cache| cache.for_repository(reference));
        let _lease = match &cache {
            Some(cache) => {
                let mut lease = Some(cache.lease(&descriptor.digest).await?);
                let hit = match usage {
                    BlobUse::Private | BlobUse::CacheOnly => {
                        cache
                            .copy_hit_with_lease(&descriptor.digest, descriptor.size as u64, &destination, &mut lease)
                            .await?
                    }
                    BlobUse::PublishedRoot | BlobUse::PublishedRootCacheOnly => {
                        cache
                            .link_root_hit(
                                &descriptor.digest,
                                descriptor.size as u64,
                                &destination,
                                integrity.context("published root requires BLAKE3 integrity")?,
                            )
                            .await?
                    }
                };
                if hit {
                    tracing::debug!(digest = %descriptor.digest, "OCI blob cache hit");
                    self.report_progress(descriptor, descriptor.size as u64, true);
                    return Ok(());
                }
                if lease.is_none() {
                    lease = Some(cache.lease(&descriptor.digest).await?);
                }
                lease
            }
            None => None,
        };
        ensure!(
            !matches!(usage, BlobUse::CacheOnly | BlobUse::PublishedRootCacheOnly),
            "required OCI blob is missing or corrupt in the local cache"
        );
        let mut chunks = self.registry.pull_blob_stream(reference, descriptor).await?;
        ensure!(
            chunks.content_length.is_none_or(|size| size == descriptor.size as u64),
            "blob size mismatch"
        );
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&destination)
            .await?;
        let mut count = 0u64;
        let mut digest = Sha256::new();
        let mut root_integrity = integrity.map(capsem_crypto::verify::Verifier::new).transpose()?;
        while let Some(chunk) = chunks.try_next().await? {
            count += chunk.len() as u64;
            ensure!(count <= descriptor.size as u64, "blob exceeds declared size");
            digest.update(&chunk);
            if let Some(verifier) = &mut root_integrity {
                verifier.update(&chunk);
            }
            file.write_all(&chunk).await?;
            self.report_progress(descriptor, count, false);
        }
        ensure!(count == descriptor.size as u64, "blob size mismatch");
        ensure!(
            format!("sha256:{:x}", digest.finalize()) == descriptor.digest,
            "blob digest mismatch"
        );
        ensure!(
            root_integrity.is_none_or(capsem_crypto::verify::Verifier::finish),
            "rootfs BLAKE3 integrity mismatch"
        );
        file.flush().await?;
        drop(file);
        if matches!(usage, BlobUse::PublishedRoot) {
            tokio::task::spawn_blocking({
                let destination = destination.clone();
                move || -> std::io::Result<()> {
                    use capsem_foundation::unix::{
                        contained::{ContainedDir, ContainedOpenOptions},
                        fs,
                    };
                    use std::os::fd::AsFd;
                    let directory = ContainedDir::open_root(destination.parent().expect("blob has parent"))?;
                    let file = directory.open_file(
                        destination.file_name().expect("blob has name"),
                        ContainedOpenOptions::read_only(),
                    )?;
                    fs::set_mode(file.as_fd(), 0o444)
                }
            })
            .await??;
        }
        if let Some(cache) = &cache {
            match usage {
                BlobUse::Private => cache.publish(&descriptor.digest, &destination).await?,
                BlobUse::PublishedRoot => cache.publish_root(&descriptor.digest, &destination).await?,
                BlobUse::CacheOnly | BlobUse::PublishedRootCacheOnly => {
                    anyhow::bail!("cache-only materialization cannot publish a download")
                }
            }
        }
        self.report_progress(descriptor, count, true);
        Ok(())
    }
}

/// A private, disposable directory under `parent` for verified downloads.
async fn staging(parent: &Path) -> Result<tempfile::TempDir> {
    let parent = parent.to_owned();
    Ok(tokio::task::spawn_blocking(move || {
        tempfile::Builder::new()
            .prefix("oci-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in(parent)
    })
    .await??)
}

fn sha256(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn validate_manifest(manifest: &mut OciImageManifest) -> Result<()> {
    ensure!(
        manifest.schema_version == 2 && manifest.layers.len() <= 128,
        "unsupported manifest schema or layer count"
    );
    ensure!(
        manifest.artifact_type.is_none() && manifest.subject.is_none(),
        "expected runnable image, not an OCI artifact"
    );
    ensure!(
        matches!(
            manifest.config.media_type.as_str(),
            IMAGE_CONFIG_MEDIA_TYPE | IMAGE_DOCKER_CONFIG_MEDIA_TYPE
        ),
        "unsupported image config type"
    );
    ensure!(
        manifest.config.size <= METADATA_LIMIT as i64,
        "config size exceeds limit"
    );
    manifest.config.media_type = IMAGE_CONFIG_MEDIA_TYPE.into();
    manifest.media_type = Some(OCI_IMAGE_MEDIA_TYPE.into());
    let mut total = 0u64;
    for descriptor in std::iter::once(&manifest.config).chain(&manifest.layers) {
        digest_hex(&descriptor.digest)?;
        ensure!(
            descriptor.size >= 0 && descriptor.size as u64 <= LAYER_LIMIT,
            "layer size exceeds limit"
        );
        ensure!(
            descriptor.urls.as_ref().is_none_or(Vec::is_empty),
            "external layer URLs are unsupported"
        );
        total += descriptor.size as u64;
        ensure!(total <= IMAGE_LIMIT, "image size exceeds limit");
    }
    for layer in &mut manifest.layers {
        layer.media_type = match layer.media_type.as_str() {
            IMAGE_LAYER_MEDIA_TYPE | IMAGE_DOCKER_LAYER_TAR_MEDIA_TYPE => IMAGE_LAYER_MEDIA_TYPE,
            IMAGE_LAYER_GZIP_MEDIA_TYPE | IMAGE_DOCKER_LAYER_GZIP_MEDIA_TYPE => IMAGE_LAYER_GZIP_MEDIA_TYPE,
            _ => anyhow::bail!("unsupported image layer compression or media type"),
        }
        .into();
    }
    Ok(())
}

#[cfg(test)]
pub(in crate::oci) mod tests;
