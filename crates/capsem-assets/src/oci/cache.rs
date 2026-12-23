//! Verified OCI blob retention. Policy is shared with the repository cache owner.

use std::{
    collections::BTreeMap,
    fs::{File, FileTimes},
    io::{Read, Write},
    os::{fd::AsFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use anyhow::{ensure, Context, Result};
use capsem_crypto::Sha256;
use capsem_foundation::{
    paths,
    poll::{poll_until, PollOpts},
    unix::{
        contained::{ContainedDir, ContainedOpenOptions, EntryKind},
        fs::ensure_private_dir,
        lock::{try_acquire, try_acquire_existing, FileLock, LockAttempt, LockMode},
    },
};
use serde::Deserialize;

use super::digest_hex;
mod inventory;
mod readiness;
mod receipts;
mod removal;

#[derive(Clone, Deserialize)]
struct Policy {
    path: PathBuf,
    #[serde(default)]
    entry_root: PathBuf,
    warm_size_bytes: u64,
    max_size_bytes: u64,
    maximum_age_hours: u64,
    #[serde(default)]
    mutation_locks: Vec<PathBuf>,
    #[serde(default)]
    protect_hardlinks: bool,
}

#[derive(Clone)]
pub(super) struct BlobCache {
    root: PathBuf,
    policy: Policy,
    namespace: String,
    tracking: Arc<Mutex<super::readiness::Tracking>>,
    reads: ReadPurpose,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadPurpose {
    Retain,
    Observe,
}

/// Release the image lease, then the cache-wide admission barrier, then
/// invalidate inventory. Invalidation before unlock could publish stale busy
/// state while the destructor is still releasing the kernel leases.
pub(super) struct MaterializationLease {
    _image: Option<FileLock>,
    _barrier: FileLock,
    _inventory: InventoryInvalidation,
}

struct InventoryInvalidation(Arc<Mutex<super::readiness::Tracking>>);

impl Drop for InventoryInvalidation {
    fn drop(&mut self) {
        if let Ok(mut tracking) = self.0.lock() {
            let _ = tracking.invalidate_inventory();
        }
    }
}

impl BlobCache {
    pub(super) fn for_observation(&self) -> Self {
        let mut cache = self.clone();
        cache.reads = ReadPurpose::Observe;
        cache
    }

    async fn lookup_lease(&self) -> Result<FileLock> {
        match self.reads {
            ReadPurpose::Retain => self.mutation_lease().await,
            ReadPurpose::Observe => read_lock(self.mutation_lock()).await,
        }
    }
    #[cfg(test)]
    pub(super) fn set_test_capacity(&mut self, warm: u64, maximum: u64) {
        self.policy.warm_size_bytes = warm;
        self.policy.max_size_bytes = maximum;
    }

    pub(super) async fn usage(&self) -> Result<super::CacheUsage> {
        let lease = read_lock(self.mutation_lock()).await?;
        let cache = self.clone();
        tokio::task::spawn_blocking(move || {
            let _lease = lease;
            super::inventory::measure(&ContainedDir::open_root(&cache.root)?)
        })
        .await?
    }

    pub(super) fn installed() -> Result<Self> {
        let (root, policy) = Self::policy()?;
        Ok(Self {
            root: paths::capsem_home().join(root).join(&policy.path),
            policy,
            namespace: String::new(),
            tracking: Arc::default(),
            reads: ReadPurpose::Retain,
        })
    }

    fn policy() -> Result<(PathBuf, Policy)> {
        #[derive(Deserialize)]
        struct Contract {
            root: PathBuf,
            stages: BTreeMap<String, Policy>,
        }
        let mut contract: Contract = toml::from_str(include_str!("../../../../config/cache.toml"))?;
        let policy = contract
            .stages
            .remove("oci-images")
            .context("missing OCI cache contract")?;
        ensure!(policy.mutation_locks.len() == 1, "OCI cache requires one mutation lock");
        ensure!(
            policy.warm_size_bytes > 0 && policy.warm_size_bytes < policy.max_size_bytes,
            "invalid OCI cache capacity"
        );
        Ok((contract.root, policy))
    }

    pub(super) fn at(root: &Path) -> Result<Self> {
        Ok(Self {
            root: root.to_owned(),
            policy: Self::policy()?.1,
            namespace: String::new(),
            tracking: Arc::default(),
            reads: ReadPurpose::Retain,
        })
    }

    pub(super) async fn prepare(&self) -> Result<()> {
        let cache = self.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&cache.root)?;
            ensure_private_dir(&cache.root)?;
            let root = ContainedDir::open_root(&cache.root)?;
            root.walk_creating(&cache.policy.entry_root, 0o700)?;
            root.descend_or_create("locks".as_ref(), 0o700)?;
            Ok(())
        })
        .await?
    }

    /// A registry manifest cannot grant access to another repository's cache.
    pub(super) fn for_repository(&self, reference: &oci_client::Reference) -> Self {
        let mut cache = self.clone();
        let repository = format!("{}/{}", reference.resolve_registry(), reference.repository());
        cache.namespace = format!("{:032x}-", capsem_crypto::xxh3::hash(repository.as_bytes()));
        cache
    }

    pub(super) fn entry_name(&self, digest: &str) -> Result<String> {
        Ok(format!("{}{}", self.namespace, digest_hex(digest)?))
    }

    /// Fixed lock stripes bound lock-file growth while coalescing equal blobs.
    pub(super) async fn lease(&self, digest: &str) -> Result<FileLock> {
        let hex = digest_hex(digest)?;
        lock_with_timeout(
            self.root.join("locks").join(format!("{}.lock", &hex[..2])),
            LockAccess::Prepare,
            LockMode::Exclusive,
            lock_timeout(LockScope::BlobStripe),
        )
        .await
    }

    /// Shared for the complete image/layout lifetime, separate from blob
    /// stripes so a nested blob lookup can never reacquire its parent's lock.
    pub(super) async fn materialization_lease(&self, key: &super::CacheKey) -> Result<MaterializationLease> {
        let mut lease = MaterializationLease {
            _image: None,
            _barrier: lock_with(
                self.root.join("locks/materialization.lock"),
                LockAccess::Prepare,
                LockMode::Shared,
            )
            .await?,
            _inventory: InventoryInvalidation(Arc::clone(&self.tracking)),
        };
        self.tracking
            .lock()
            .map_err(|_| anyhow::anyhow!("OCI tracking lock poisoned"))?
            .invalidate_inventory()?;
        lease._image = Some(
            lock_with(
                self.root
                    .join("locks")
                    .join(format!("materialize-{}.lock", key.as_str())),
                LockAccess::Prepare,
                LockMode::Shared,
            )
            .await?,
        );
        Ok(lease)
    }

    fn mutation_lock(&self) -> PathBuf {
        self.root.join(&self.policy.mutation_locks[0])
    }

    #[cfg(test)]
    pub(super) async fn copy_hit(&self, digest: &str, size: u64, destination: &Path) -> Result<bool> {
        self.copy_hit_with_lease(digest, size, destination, &mut None).await
    }

    pub(super) async fn copy_hit_with_lease(
        &self,
        digest: &str,
        size: u64,
        destination: &Path,
        stripe_lease: &mut Option<FileLock>,
    ) -> Result<bool> {
        let lease = self.lookup_lease().await?;
        let cache = self.clone();
        let hex = self.entry_name(digest)?;
        let opened = tokio::task::spawn_blocking(move || -> Result<Option<File>> {
            let root = ContainedDir::open_root(&cache.root)?.walk(&cache.policy.entry_root)?;
            match root.open_file(hex.as_ref(), ContainedOpenOptions::read_only()) {
                Ok(file) => {
                    if cache.reads == ReadPurpose::Retain {
                        file.set_times(FileTimes::new().set_modified(SystemTime::now()))?;
                    }
                    Ok(Some(file))
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error.into()),
            }
        })
        .await??;
        drop(lease);
        let Some(file) = opened else {
            return Ok(false);
        };
        *stripe_lease = None;
        let destination = destination.to_owned();
        let digest = digest.to_owned();
        // Holding the opened file is enough: pruning may unlink its name but
        // cannot invalidate this reader. Staging never shares writable inodes.
        tokio::task::spawn_blocking(move || verified_copy(file, &destination, &digest, size)).await?
    }

    /// Published roots use a separate immutable namespace. A layout's link
    /// protects the generation until its session share holds another link.
    pub(super) async fn link_root_hit(
        &self,
        digest: &str,
        size: u64,
        destination: &Path,
        integrity: &str,
    ) -> Result<bool> {
        capsem_crypto::verify::blake3_digest(integrity)?;
        ensure!(
            self.policy.protect_hardlinks,
            "published roots require cache link protection"
        );
        let lease = self.lookup_lease().await?;
        let cache = self.clone();
        let name = format!("immutable-{}", self.entry_name(digest)?);
        let (digest, destination) = (integrity.to_owned(), destination.to_owned());
        tokio::task::spawn_blocking(move || -> Result<bool> {
            let _lease = lease;
            let directory = ContainedDir::open_root(&cache.root)?.walk(&cache.policy.entry_root)?;
            let file = match directory.open_file(name.as_ref(), ContainedOpenOptions::read_only()) {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                Err(error) => return Err(error.into()),
            };
            let metadata = file.metadata()?;
            if cache.reads == ReadPurpose::Observe {
                if metadata.mode() & 0o777 != 0o444 || !verified_copy(file, &destination, &digest, size)? {
                    return Ok(false);
                }
                let target = ContainedDir::open_root(destination.parent().context("root destination parent")?)?;
                let file = target.open_file(
                    destination.file_name().context("root destination name")?,
                    ContainedOpenOptions::read_only(),
                )?;
                capsem_foundation::unix::fs::set_mode(file.as_fd(), 0o444)?;
                return Ok(true);
            }
            let valid = metadata.mode() & 0o777 == 0o444 && verified_bytes(file, &digest, size, |_| Ok(()))?;
            if !valid {
                ensure!(
                    metadata.nlink() == 1,
                    "active immutable cache payload is corrupt or writable"
                );
                directory.remove_non_directory(name.as_ref())?;
                return Ok(false);
            }
            let target = ContainedDir::open_root(destination.parent().context("root destination parent")?)?;
            directory.hard_link(
                name.as_ref(),
                &target,
                destination.file_name().context("root destination name")?,
            )?;
            directory
                .open_file(name.as_ref(), ContainedOpenOptions::read_only())?
                .set_times(FileTimes::new().set_modified(SystemTime::now()))?;
            Ok(true)
        })
        .await?
    }

    /// The producer has already verified this private, read-only payload.
    /// Publish its inode once; this namespace never overwrites a generation.
    pub(super) async fn publish_root(&self, digest: &str, source: &Path) -> Result<()> {
        ensure!(
            self.policy.protect_hardlinks,
            "published roots require cache link protection"
        );
        let lease = self.mutation_lease().await?;
        let cache = self.clone();
        let name = format!("immutable-{}", self.entry_name(digest)?);
        let source = source.to_owned();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let _lease = lease;
            let directory = ContainedDir::open_root(&cache.root)?.walk(&cache.policy.entry_root)?;
            let from = ContainedDir::open_root(source.parent().context("root source parent")?)?;
            let leaf = source.file_name().context("root source name")?;
            let file = from.open_file(leaf, ContainedOpenOptions::read_only())?;
            ensure!(
                file.metadata()?.mode() & 0o777 == 0o444,
                "published root must be read-only"
            );
            capsem_foundation::unix::fs::sync(file.as_fd())?;
            from.hard_link(leaf, &directory, name.as_ref())?;
            if let Err(error) = directory
                .sync()
                .map_err(anyhow::Error::from)
                .and_then(|()| cache.prune(&directory))
            {
                directory.remove_non_directory(name.as_ref())?;
                return Err(error);
            }
            Ok(())
        })
        .await?
    }

    pub(super) async fn publish(&self, digest: &str, source: &Path) -> Result<()> {
        let lease = self.mutation_lease().await?;
        let cache = self.clone();
        let hex = self.entry_name(digest)?;
        let source = source.to_owned();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let _lease = lease;
            let directory = ContainedDir::open_root(&cache.root)?.walk(&cache.policy.entry_root)?;
            let mut temporary = tempfile::Builder::new()
                .prefix(".partial-")
                .tempfile_in(directory.path())?;
            std::io::copy(&mut File::open(source)?, &mut temporary)?;
            temporary.as_file().sync_all()?;
            temporary.persist(directory.path().join(hex))?;
            cache.prune(&directory)
        })
        .await?
    }

    /// Metadata is bounded and rehashed before it can drive offline blob reads.
    pub(super) async fn read_metadata(&self, digest: &str, maximum: usize) -> Result<Option<Vec<u8>>> {
        let lease = self.lookup_lease().await?;
        let cache = self.clone();
        let name = self.entry_name(digest)?;
        let digest = digest.to_owned();
        tokio::task::spawn_blocking(move || -> Result<Option<Vec<u8>>> {
            let _lease = lease;
            let directory = ContainedDir::open_root(&cache.root)?.walk(&cache.policy.entry_root)?;
            let file = match directory.open_file(name.as_ref(), ContainedOpenOptions::read_only()) {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error.into()),
            };
            let size = file.metadata()?.len();
            ensure!(size <= maximum as u64, "cached metadata exceeds limit");
            if cache.reads == ReadPurpose::Retain {
                file.set_times(FileTimes::new().set_modified(SystemTime::now()))?;
            }
            let mut bytes = Vec::with_capacity(usize::try_from(size)?);
            let valid = verified_bytes(file, &digest, size, |chunk| {
                bytes.extend_from_slice(chunk);
                Ok(())
            })?;
            Ok(valid.then_some(bytes))
        })
        .await?
    }

    pub(super) async fn publish_metadata(&self, digest: &str, bytes: &[u8]) -> Result<()> {
        ensure!(
            format!("sha256:{:x}", Sha256::digest(bytes)) == digest,
            "metadata digest mismatch"
        );
        let (root, bytes) = (self.root.clone(), bytes.to_owned());
        let source = tokio::task::spawn_blocking(move || -> Result<tempfile::NamedTempFile> {
            let mut source = tempfile::NamedTempFile::new_in(root)?;
            source.write_all(&bytes)?;
            Ok(source)
        })
        .await??;
        self.publish(digest, source.path()).await
    }

    fn prune(&self, directory: &ContainedDir) -> Result<()> {
        self.prune_keeping(directory, None)
    }

    /// Reclaim what no receipt names once it is older than the policy age, and
    /// anything, least recently used first, while the cache is over capacity.
    ///
    /// A receipt is a complete image a saved environment starts from, possibly
    /// offline, so idleness alone never takes one of its blobs. Receipts are
    /// written once and not touched by use: they go when their last blob does.
    fn prune_keeping(&self, directory: &ContainedDir, keep: Option<(u64, u64)>) -> Result<()> {
        let root = ContainedDir::open_root(&self.root)?;
        let expected = root.walk(&self.policy.entry_root)?.metadata()?;
        let actual = directory.metadata()?;
        ensure!(
            (expected.dev(), expected.ino()) == (actual.dev(), actual.ino()),
            "OCI cache directory changed before pruning"
        );
        let mut entries = directory.entries()?;
        entries.sort_by_key(|entry| (entry.mtime_secs, entry.name.clone()));
        let mut used = super::inventory::measure(&root)?.allocated_bytes;
        let target = if used > self.policy.max_size_bytes {
            self.policy.warm_size_bytes
        } else {
            used
        };
        let mut images = Vec::new();
        for entry in &entries {
            let name = entry.name.to_string_lossy();
            let key = name
                .strip_prefix("receipt-")
                .and_then(|key| super::CacheKey::parse(key).ok());
            if let Some(Ok(Some(receipt))) = key.map(|key| receipts::read(directory, &key)) {
                images.push((entry.name.clone(), removal::names(self, &receipt)?));
            }
        }
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_secs();
        for entry in entries {
            if keep == Some((entry.identity.dev, entry.identity.ino)) {
                continue;
            }
            let name = entry.name.to_string_lossy();
            let identity = name.strip_prefix("immutable-").unwrap_or(&name);
            let abandoned = name.starts_with(".partial-") || inventory::is_superseded_blob_identity(identity);
            if entry.kind != EntryKind::File || !(abandoned || inventory::is_owned_blob_identity(identity)) {
                continue;
            }
            let expired = now.saturating_sub(entry.mtime_secs) > self.policy.maximum_age_hours * 3600
                && !images.iter().any(|(_, blobs)| blobs.contains_key(name.as_ref()));
            if abandoned || expired || used > target {
                if self.policy.protect_hardlinks
                    && directory
                        .open_file(&entry.name, ContainedOpenOptions::read_only())?
                        .metadata()?
                        .nlink()
                        > 1
                {
                    continue;
                }
                directory.remove_non_directory(&entry.name)?;
                tracing::debug!(entry = %name, allocated_bytes = entry.allocated, expired, "pruned OCI cache entry");
                used = used.saturating_sub(entry.allocated);
            }
        }
        for (receipt, blobs) in images {
            let mut remaining = false;
            for blob in blobs.keys() {
                remaining |= directory.entry_kind(blob.as_ref())?.is_some();
            }
            if !remaining {
                directory.remove_non_directory(&receipt)?;
            }
        }
        self.check_capacity(&root)
    }

    fn check_capacity(&self, root: &ContainedDir) -> Result<()> {
        ensure!(
            super::inventory::measure(root)?.allocated_bytes <= self.policy.max_size_bytes,
            "OCI cache capacity is held by protected or unrecognized entries"
        );
        Ok(())
    }
}

const CACHE_LOCK_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy)]
enum LockAccess {
    Prepare,
    Read,
    Existing,
}

#[derive(Clone, Copy)]
enum LockScope {
    BlobStripe,
    Cache,
}

fn lock_timeout(scope: LockScope) -> Duration {
    match scope {
        LockScope::BlobStripe => super::PULL_TIMEOUT,
        LockScope::Cache => CACHE_LOCK_TIMEOUT,
    }
}

async fn lock(path: PathBuf) -> Result<FileLock> {
    lock_with(path, LockAccess::Prepare, LockMode::Exclusive).await
}

async fn read_lock(path: PathBuf) -> Result<FileLock> {
    lock_with(path, LockAccess::Read, LockMode::Exclusive).await
}

async fn lock_with(path: PathBuf, access: LockAccess, mode: LockMode) -> Result<FileLock> {
    lock_with_timeout(path, access, mode, lock_timeout(LockScope::Cache)).await
}

async fn lock_with_timeout(path: PathBuf, access: LockAccess, mode: LockMode, timeout: Duration) -> Result<FileLock> {
    poll_until(PollOpts::new("oci-cache-lock", timeout), || {
        let path = path.clone();
        async move {
            match tokio::task::spawn_blocking(move || {
                if !matches!(access, LockAccess::Prepare) {
                    match try_acquire_existing(&path, mode) {
                        Err(error)
                            if error.kind() == std::io::ErrorKind::NotFound && matches!(access, LockAccess::Read) => {}
                        result => return result,
                    }
                }
                try_acquire(&path, mode)
            })
            .await
            {
                Ok(Ok(LockAttempt::Contended)) => None,
                Ok(Ok(LockAttempt::Acquired(lease))) => Some(Ok(lease)),
                Ok(Err(error)) => Some(Err(anyhow::Error::from(error))),
                Err(error) => Some(Err(anyhow::Error::from(error))),
            }
        }
    })
    .await
    .map_err(|error| anyhow::anyhow!("OCI cache lock timed out: {error:?}"))?
}

fn verified_copy(source: File, destination: &Path, expected: &str, size: u64) -> Result<bool> {
    if source.metadata()?.len() != size {
        return Ok(false);
    }
    let mut target = tempfile::NamedTempFile::new_in(destination.parent().context("blob destination parent")?)?;
    if !verified_bytes(source, expected, size, |bytes| target.write_all(bytes))? {
        return Ok(false);
    }
    target.persist_noclobber(destination)?;
    Ok(true)
}

fn verified_bytes(
    mut source: File,
    expected: &str,
    size: u64,
    mut consume: impl FnMut(&[u8]) -> std::io::Result<()>,
) -> Result<bool> {
    if source.metadata()?.len() != size {
        return Ok(false);
    }
    let mut digest = capsem_crypto::verify::Verifier::new(expected)?;
    let mut count = 0u64;
    let mut bytes = vec![0; 65536];
    loop {
        let read = source.read(&mut bytes)?;
        if read == 0 {
            break;
        }
        count += read as u64;
        if count > size {
            return Ok(false);
        }
        digest.update(&bytes[..read]);
        consume(&bytes[..read])?;
    }
    if count != size || !digest.finish() {
        return Ok(false);
    }
    Ok(true)
}

#[cfg(test)]
mod tests;
