use super::*;
use crate::tests::{write_minimal_deb_with_control, write_minimal_deb_with_file};

#[test]
fn binary_files_from_deb_records_contained_executable_inventory() {
    let temp = tempfile::tempdir().expect("tempdir");
    let deb_path = temp.path().join("Capsem_1.4.1234567890_arm64.deb");
    let executable = b"real capsem executable bytes";
    write_minimal_deb_with_file(
        &deb_path,
        "usr/bin/capsem-app",
        executable,
        release_graph::PackageArchitecture::Arm64,
    );

    let (files, refs) = binary_files_from_artifacts(&[deb_path]).expect("binary files");
    assert!(refs.is_empty());

    assert_eq!(files.len(), 1);
    let package = &files[0];
    assert_eq!(package.name, "Capsem_1.4.1234567890_arm64.deb");
    assert_eq!(package.binaries.len(), 1);
    let binary = &package.binaries[0];
    assert_eq!(binary.name, "capsem-app");
    assert_eq!(binary.installed_path, "/usr/bin/capsem-app");
    assert_eq!(binary.size, executable.len() as u64);
    assert_eq!(binary.sha256, format!("{:x}", Sha256::digest(executable)));
    assert_eq!(
        binary.blake3,
        capsem_crypto::blake3::hash(executable).to_hex().to_string()
    );
}

#[test]
fn binary_files_from_deb_rejects_filename_control_architecture_mismatch() {
    let temp = tempfile::tempdir().expect("tempdir");
    let deb_path = temp.path().join("Capsem_1.4.1234567890_amd64.deb");
    write_minimal_deb_with_file(
        &deb_path,
        "usr/bin/capsem-app",
        b"executable",
        release_graph::PackageArchitecture::Arm64,
    );

    let error = binary_files_from_artifacts(&[deb_path]).expect_err("filename/control architecture mismatch rejected");

    assert!(
        format!("{error:#}").contains("filename architecture amd64 does not match control Architecture arm64"),
        "{error:#}"
    );
}

#[test]
fn binary_files_from_deb_rejects_missing_control_architecture() {
    let temp = tempfile::tempdir().expect("tempdir");
    let deb_path = temp.path().join("Capsem_1.4.1234567890_amd64.deb");
    write_minimal_deb_with_control(
        &deb_path,
        "usr/bin/capsem-app",
        b"executable",
        b"Package: capsem\nVersion: 1.0.0\n",
    );

    let error = binary_files_from_artifacts(&[deb_path]).expect_err("missing control Architecture rejected");

    assert!(format!("{error:#}").contains("missing Architecture"), "{error:#}");
}

#[test]
fn host_spdx_requires_sha256_file_checksums() {
    let temp = tempfile::tempdir().expect("tempdir");
    let sbom_path = temp.path().join("capsem-sbom.spdx.json");
    let sha1_only = br#"{
          "spdxVersion": "SPDX-2.3",
          "files": [
            {
              "SPDXID": "SPDXRef-File-capsem-gateway",
              "fileName": "/usr/bin/capsem-gateway",
              "checksums": [
                {
                  "algorithm": "SHA1",
                  "checksumValue": "2a2bebeee60f894f3599e06c755c91944f1c3cc8"
                }
              ]
            }
          ]
        }"#;

    let error = host_spdx_file_refs(sha1_only, &sbom_path).expect_err("SHA1-only SPDX file checksums rejected");

    assert!(format!("{error:#}").contains("missing SHA256 checksum"), "{error:#}");
}

#[test]
fn host_spdx_accepts_sha256_file_checksums() {
    let temp = tempfile::tempdir().expect("tempdir");
    let sbom_path = temp.path().join("capsem-sbom.spdx.json");
    let with_sha256 = br#"{
          "spdxVersion": "SPDX-2.3",
          "files": [
            {
              "SPDXID": "SPDXRef-File-capsem-gateway",
              "fileName": "/usr/bin/capsem-gateway",
              "checksums": [
                {
                  "algorithm": "SHA256",
                  "checksumValue": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                }
              ]
            }
          ]
        }"#;

    host_spdx_file_refs(with_sha256, &sbom_path).expect("SPDX file with SHA256 checksum validates");
}
