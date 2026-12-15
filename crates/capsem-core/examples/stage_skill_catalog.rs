//! Assemble a bounded catalog layer for one first-party skill directory.
use anyhow::{ensure, Context, Result};
use capsem_config::catalogs::{CatalogDocument, CatalogKind, SkillCatalogEntry, SkillFile, SkillPayload};
use capsem_core::environment::CatalogContentEntry;
use capsem_crypto::Sha256;
use capsem_proto::{
    catalogs::ENVIRONMENT_CATALOG_SCHEMA_VERSION, CATALOG_MAX_DOCUMENT_BYTES, CATALOG_MAX_SKILL_FILE_BYTES,
};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let input = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut bytes = Vec::new();
    input
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .with_context(|| format!("read {}", path.display()))?;
    ensure!(
        bytes.len() <= limit,
        "{} exceeds its catalog byte limit",
        path.display()
    );
    Ok(bytes)
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let directory = PathBuf::from(args.next().context("usage: stage_skill_catalog <skill-directory>")?);
    ensure!(args.next().is_none(), "usage: stage_skill_catalog <skill-directory>");
    let metadata = serde_json::from_slice(&read_bounded(
        &directory.join("metadata.json"),
        CATALOG_MAX_DOCUMENT_BYTES,
    )?)
    .context("parse skill catalog metadata")?;
    let content = String::from_utf8(read_bounded(&directory.join("SKILL.md"), CATALOG_MAX_SKILL_FILE_BYTES)?)
        .context("skill content must be UTF-8")?;
    let sha256 = format!("sha256:{:x}", Sha256::digest(content.as_bytes()));
    let document = CatalogDocument {
        schema_version: ENVIRONMENT_CATALOG_SCHEMA_VERSION,
        kind: CatalogKind::Skills,
        entries: vec![SkillCatalogEntry {
            metadata,
            payload: Some(SkillPayload {
                files: BTreeMap::from([("SKILL.md".into(), SkillFile { sha256, content })]),
            }),
        }],
    };
    document.validate().map_err(anyhow::Error::msg)?;
    document.entries[0].verify_contents()?;
    let layer = serde_json::to_vec(&document)?;
    ensure!(
        layer.len() <= CATALOG_MAX_DOCUMENT_BYTES,
        "catalog layer exceeds its byte limit"
    );
    io::stdout().lock().write_all(&layer)?;
    Ok(())
}
