use super::*;

const IMAGE: &[u8] = b"runtime image";

/// A runtime image published as a file, and an empty place to install it.
struct Published {
    _root: tempfile::TempDir,
    manifest: String,
    installed: PathBuf,
    download: ReleaseChannelAssetDownload,
}

fn published(served: &[u8]) -> Published {
    let root = tempfile::tempdir().unwrap();
    let image = root.path().join("rootfs.erofs");
    std::fs::write(&image, served).unwrap();
    let installed = root.path().join("installed");
    std::fs::create_dir_all(&installed).unwrap();
    let url = |path: &Path| reqwest::Url::from_file_path(path).unwrap().to_string();
    Published {
        manifest: url(&root.path().join("manifest.json")),
        installed,
        download: ReleaseChannelAssetDownload {
            logical_name: "rootfs.erofs".to_string(),
            url: url(&image),
            size: IMAGE.len() as u64,
            blake3: capsem_crypto::blake3::hash(IMAGE).to_hex().to_string(),
            sha256: format!("{:x}", Sha256::digest(IMAGE)),
        },
        _root: root,
    }
}

impl Published {
    async fn install(&self) -> Result<()> {
        download_release_channel_runtime_asset(&self.installed, &self.manifest, &self.download).await
    }

    fn files(&self) -> Vec<PathBuf> {
        regular_files_below(&self.installed).unwrap()
    }
}

#[tokio::test]
async fn an_image_that_is_not_the_signed_one_is_never_installed() {
    let other = vec![b'x'; IMAGE.len()];
    let mut wrong_sha256 = published(IMAGE);
    wrong_sha256.download.sha256 = format!("{:x}", Sha256::digest(&other));
    for (case, expected) in [
        (published(&IMAGE[1..]), "size mismatch"),
        (published(&other), "hash mismatch"),
        (wrong_sha256, "sha256 mismatch"),
    ] {
        let error = format!("{:#}", case.install().await.unwrap_err());
        assert!(error.contains(expected), "{expected}: {error}");
        assert_eq!(case.files(), Vec::<PathBuf>::new(), "{expected}");
    }
}

#[tokio::test]
async fn an_installed_image_that_was_changed_is_replaced() {
    let case = published(IMAGE);
    case.install().await.unwrap();
    let [image] = case.files().try_into().unwrap();
    for damaged in [&b"runtime imagf"[..], b"", b"runtime image and more"] {
        std::fs::remove_file(&image).unwrap();
        std::fs::write(&image, damaged).unwrap();
        case.install().await.unwrap();
        assert_eq!(std::fs::read(&image).unwrap(), IMAGE);
    }
}

#[tokio::test]
async fn an_image_address_of_another_kind_is_refused() {
    for url in ["ftp://example.com/rootfs.erofs", "data:text/plain,runtime%20image"] {
        let mut case = published(IMAGE);
        case.download.url = url.to_string();
        case.install().await.unwrap_err();
        assert_eq!(case.files(), Vec::<PathBuf>::new(), "{url}");
    }
}
