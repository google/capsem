//! Host-owned resolution capabilities. Unconnected sources refuse resolution;
//! callers cannot replace them with self-attested pins or cached metadata.
use crate::{container_setup::images, AppError, ServiceState};
use axum::http::StatusCode;
use capsem_config::{
    catalogs::{CatalogKind, McpCatalogDefinition},
    environment::{EnvironmentCatalogPin, EnvironmentCatalogSelection, EnvironmentImage},
};
use capsem_core::environment::{EnvironmentImagePin, EnvironmentPinResolver, EnvironmentResolutionError};
use std::sync::Arc;

pub(crate) mod catalogs;
mod repositories;

pub(super) struct Sources(pub(super) Arc<ServiceState>);
impl Sources {
    pub(super) async fn image_update(
        self,
        image: EnvironmentImage,
    ) -> Result<Option<EnvironmentImage>, EnvironmentResolutionError> {
        images::available_update(&self.0, &image).await.map_err(image_error)
    }
}

impl EnvironmentPinResolver for Sources {
    async fn image(&self, reference: &str) -> Result<EnvironmentImagePin, EnvironmentResolutionError> {
        let admitted = images::pull_image(
            &self.0,
            capsem_api::ImagePullRequest {
                image: reference.into(),
                registry: None,
            },
        )
        .await
        .map_err(image_error)?;
        Ok(EnvironmentImagePin {
            digest: admitted.resolved.digest().to_string(),
            version: admitted.resolved_version,
        })
    }

    async fn repository(&self, repository: &str, reference: &str) -> Result<String, EnvironmentResolutionError> {
        repositories::resolve(&self.0, repository, reference).await
    }

    async fn catalog(
        &self,
        kind: CatalogKind,
        selection: &EnvironmentCatalogSelection,
    ) -> Result<EnvironmentCatalogPin, EnvironmentResolutionError> {
        catalogs::resolve(&self.0, kind, selection).await
    }

    async fn admit_catalog(
        &self,
        kind: CatalogKind,
        pin: &EnvironmentCatalogPin,
    ) -> Result<(), EnvironmentResolutionError> {
        catalogs::admit(&self.0, kind, pin).await
    }

    async fn mcp_catalog_definition(
        &self,
        pin: &EnvironmentCatalogPin,
    ) -> Result<McpCatalogDefinition, EnvironmentResolutionError> {
        catalogs::mcp_definition(&self.0, pin).await
    }
}
fn image_error(error: AppError) -> EnvironmentResolutionError {
    match error.status {
        StatusCode::FORBIDDEN => EnvironmentResolutionError::Refused,
        StatusCode::BAD_REQUEST => EnvironmentResolutionError::InvalidIntent,
        _ => EnvironmentResolutionError::Unavailable,
    }
}
