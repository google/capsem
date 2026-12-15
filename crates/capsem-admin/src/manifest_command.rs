//! CLI ownership for the commands that read and author release manifests.
use std::{fs, path::PathBuf};

use anyhow::{Context, Result};
use capsem_assets::asset_manager::ManifestV2;
use capsem_proto::catalogs::{CatalogKind, CatalogSourceDescriptor, ENVIRONMENT_CATALOG_SCHEMA_VERSION};
use clap::{Args, Parser, Subcommand};

use super::{
    corporate_manifest_command, is_release_graph_manifest_value, manifest_generate_command, manifest_report,
    require_json_string, validate_assets_channel_graph_manifest, validate_channel_name, ManifestCorporateArgs,
    ManifestGenerateArgs,
};

#[derive(Debug, Parser)]
pub(super) struct ManifestCommand {
    #[command(subcommand)]
    command: ManifestSubcommand,
}

#[derive(Debug, Subcommand)]
enum ManifestSubcommand {
    Check(ManifestCheckArgs),
    Generate(ManifestGenerateArgs),
    /// Author a corporation-owned manifest from official packages and an owned runtime.
    Corporate(ManifestCorporateArgs),
    /// Print a candidate manifest with one catalog source set or removed.
    Catalog(ManifestCatalogArgs),
}

impl ManifestCommand {
    pub(super) fn run(self) -> Result<()> {
        match self.command {
            ManifestSubcommand::Check(args) => manifest_check_command(args),
            ManifestSubcommand::Generate(args) => manifest_generate_command(args),
            ManifestSubcommand::Corporate(args) => corporate_manifest_command(args),
            ManifestSubcommand::Catalog(args) => manifest_catalog_command(args),
        }
    }
}

#[derive(Debug, Args)]
struct ManifestCheckArgs {
    /// Manifest JSON file to validate.
    path: PathBuf,
    /// Emit a machine-readable manifest report.
    #[arg(long)]
    json: bool,
}

fn manifest_check_command(args: ManifestCheckArgs) -> Result<()> {
    let content = fs::read_to_string(&args.path).with_context(|| format!("read manifest {}", args.path.display()))?;
    let value = serde_json::from_str(&content).with_context(|| format!("parse manifest {}", args.path.display()))?;
    if is_release_graph_manifest_value(&value) || value.get("format").is_none() {
        validate_release_graph(&value).with_context(|| format!("validate release graph {}", args.path.display()))?;
    }
    let manifest =
        ManifestV2::from_json(&content).with_context(|| format!("parse manifest {}", args.path.display()))?;
    let report = manifest_report(&args.path, &manifest, None, None)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "valid: manifest {} ({} asset releases)",
            args.path.display(),
            report.releases
        );
    }
    Ok(())
}

#[derive(Debug, Args)]
struct ManifestCatalogArgs {
    /// Existing channel manifest to read.
    path: PathBuf,
    /// Catalog source to change.
    #[arg(value_parser = clap::builder::PossibleValuesParser::new(CatalogKind::ALL.map(CatalogKind::as_str)))]
    kind: String,
    /// Published OCI reference for the catalog.
    #[arg(long, required_unless_present = "remove", conflicts_with = "remove")]
    reference: Option<String>,
    /// Deselect the catalog source.
    #[arg(long)]
    remove: bool,
}

fn manifest_catalog_command(args: ManifestCatalogArgs) -> Result<()> {
    let content = fs::read(&args.path).with_context(|| format!("read {}", args.path.display()))?;
    let manifest = serde_json::from_slice(&content).with_context(|| format!("parse {}", args.path.display()))?;
    let candidate = edit_manifest_catalog(manifest, &args)?;
    println!("{}", serde_json::to_string_pretty(&candidate)?);
    Ok(())
}

fn validate_release_graph(manifest: &serde_json::Value) -> Result<String> {
    let channel = require_json_string(manifest, &["channel"])?;
    validate_channel_name(&channel)?;
    validate_assets_channel_graph_manifest(manifest, &channel)?;
    Ok(channel)
}

fn edit_manifest_catalog(mut manifest: serde_json::Value, args: &ManifestCatalogArgs) -> Result<serde_json::Value> {
    let channel = validate_release_graph(&manifest)?;
    if let Some(reference) = &args.reference {
        let source = CatalogSourceDescriptor {
            reference: reference.clone(),
            schema_version: ENVIRONMENT_CATALOG_SCHEMA_VERSION,
        };
        manifest["catalogs"][&args.kind] = serde_json::to_value(source)?;
    } else if let Some(catalogs) = manifest.get_mut("catalogs").and_then(serde_json::Value::as_object_mut) {
        catalogs.remove(&args.kind);
        if catalogs.is_empty() {
            manifest
                .as_object_mut()
                .expect("validated graph object")
                .remove("catalogs");
        }
    }
    validate_assets_channel_graph_manifest(&manifest, &channel)?;
    Ok(manifest)
}

#[cfg(test)]
mod tests;
