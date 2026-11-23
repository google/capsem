# Environment catalog content

`skills/capsem-sandbox` is the first-party skill for working inside Capsem.
Its metadata and instructions are the source of the skill catalog entry.
Change the entry version when changing published content.

From the repository root, build a validated skill layer and stage it as an
OCI layout. This procedure uses Cargo and ORAS.

```bash
stage=$(mktemp -d)
python3 build_system/scripts/ci/run-bounded-command.py --timeout-seconds 600 -- \
  cargo run --locked --quiet -p capsem-core --example stage_skill_catalog -- \
  catalogs/skills/capsem-sandbox > "$stage/catalog.json"
version=$(jq -er '.entries[0].metadata.version' "$stage/catalog.json")
media=application/vnd.capsem.skills.catalog.v1+json
(
  cd "$stage"
  oras push --oci-layout --artifact-type "$media" "layout:$version" "catalog.json:$media"
  oras pull --oci-layout "layout:$version" -o roundtrip
  cmp catalog.json roundtrip/catalog.json
)
```

Catalog publication is independent of binary and runtime releases. The release
manifest or the corporate override identifies the selected OCI source through
`catalogs.skills.reference` and `catalogs.skills.schema_version`. See
[the release contract](../RELEASE.md) for publication and source authority.
