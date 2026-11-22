use super::*;
use capsem_api::environments::CatalogSourceOrigin;
use capsem_config::catalogs::{CatalogSourceDescriptor, SelectedCatalogSource};

fn source(name: &str) -> ValidatedCatalogSource {
    ValidatedCatalogSource::new(
        CatalogKind::Skills,
        SelectedCatalogSource {
            source: &CatalogSourceDescriptor {
                reference: format!("registry.example/team/{name}:stable"),
                schema_version: 1,
            },
            origin: CatalogSourceOrigin::Manifest,
        },
    )
    .unwrap()
}

fn policy(source: &ValidatedCatalogSource) -> [CatalogStatus; 3] {
    CatalogKind::ALL.map(|kind| {
        let mut status = unavailable(kind, CatalogRefreshError::MissingSource);
        if kind == source.kind() {
            status.reference = Some(source.reference().to_string());
            status.origin = Some(source.origin());
            status.availability = CatalogAvailability::Unverified;
            status.error = None;
        }
        status
    })
}

#[test]
fn late_policy_or_refresh_results_cannot_overwrite_a_newer_catalog_observation() {
    let cache = Cache::default();
    let first = source("first");
    let second = source("second");
    cache.observe_policy(cache.begin(), policy(&first));
    let old_policy = cache.begin();
    let old_refresh = cache.begin();
    cache.observe_policy(cache.begin(), policy(&second));
    cache.observe_policy(old_policy, policy(&first));
    cache.observe_refresh(old_refresh, &first, Ok(("old", 10)));
    assert_eq!(cache.read(), policy(&second));

    // If policy leaves a source and later picks it again, work started
    // before that replacement still cannot speak for the new observation.
    cache.observe_policy(cache.begin(), policy(&first));
    cache.observe_refresh(old_refresh, &first, Ok(("old", 10)));
    assert_eq!(cache.read(), policy(&first));
    let slow = cache.begin();
    let fast = cache.begin();
    cache.observe_refresh(fast, &first, Ok(("fresh", 30)));
    cache.observe_refresh(slow, &first, Err(CatalogRefreshError::RegistryUnavailable));
    let latest = &cache.read()[0];
    assert_eq!(latest.digest.as_deref(), Some("fresh"));
    assert_eq!(latest.last_successful_refresh, Some(30));
    assert_eq!(latest.availability, CatalogAvailability::Available);
}
