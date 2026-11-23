use super::*;
use crate::{tests::test_runtime_graph, Cli};

#[test]
fn manifest_catalog_requires_an_explicit_set_or_remove() {
    let base = ["capsem-admin", "manifest", "catalog", "manifest.json", "skills"];
    let reference = ["--reference", "registry.example.test/catalog:stable"];
    for action in [&reference[..], &["--remove"][..]] {
        assert!(Cli::try_parse_from(base.into_iter().chain(action.iter().copied())).is_ok());
    }
    assert!(Cli::try_parse_from(base).is_err());
    assert!(Cli::try_parse_from(base.into_iter().chain(reference).chain(["--remove"])).is_err());
}

#[test]
fn manifest_catalog_edits_only_the_selected_source() {
    let original = test_runtime_graph("stable", "2030.0101.1");
    let mut args = ManifestCatalogArgs {
        path: "manifest.json".into(),
        kind: "skills".into(),
        reference: Some("registry.example.test/skills:stable".into()),
        remove: false,
    };
    let with_skills = edit_manifest_catalog(original.clone(), &args).unwrap();
    assert_eq!(with_skills["catalogs"]["skills"]["schema_version"], 1);
    assert_eq!(
        with_skills["catalogs"]["skills"]["reference"],
        "registry.example.test/skills:stable"
    );

    args.kind = "mcp".into();
    assert!(edit_manifest_catalog(with_skills.clone(), &args)
        .unwrap_err()
        .to_string()
        .contains("invalid mcp catalog source descriptor"));
    args.reference = Some(format!("registry.example.test/mcp@sha256:{}", "a".repeat(64)));
    let with_both = edit_manifest_catalog(with_skills.clone(), &args).unwrap();
    assert_eq!(with_both["catalogs"]["skills"], with_skills["catalogs"]["skills"]);

    args.reference = None;
    args.remove = true;
    assert_eq!(edit_manifest_catalog(with_both, &args).unwrap(), with_skills);
    args.kind = "skills".into();
    assert_eq!(edit_manifest_catalog(with_skills, &args).unwrap(), original);
    assert_eq!(edit_manifest_catalog(original.clone(), &args).unwrap(), original);
}
