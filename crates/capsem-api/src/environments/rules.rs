use super::EnvironmentRevisionReference;
use capsem_config::{DetectionLevel, SecurityRuleAction};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Compiled rules for a saved blueprint under current corporate policy.
/// A running VM can still be bound to an older revision or policy snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentRuleListResponse {
    pub revision: EnvironmentRevisionReference,
    /// Enforcement order, with lower priorities evaluated first.
    pub access: Vec<EnvironmentEffectiveAccessRule>,
    /// Observations have severity and do not make access decisions.
    pub detection: Vec<EnvironmentEffectiveDetectionRule>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EnvironmentRuleSource {
    Builtin,
    Corporate,
    Environment,
    Catalog,
    EnvironmentMcp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentEffectiveAccessRule {
    pub id: String,
    pub name: String,
    pub condition: String,
    pub action: SecurityRuleAction,
    pub priority: i32,
    pub enabled: bool,
    pub source: EnvironmentRuleSource,
    pub locked: bool,
    #[schema(required = true)]
    pub detection_level: Option<DetectionLevel>,
    /// Why the rule cannot do what its action promises, for a rule saved before
    /// such rules were refused.
    #[schema(required = true)]
    pub unenforced_reason: Option<String>,
    /// A direct custom rule's key in the saved specification, when editable.
    #[schema(required = true)]
    pub editable_key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentEffectiveDetectionRule {
    pub id: String,
    pub name: String,
    pub condition: String,
    pub level: DetectionLevel,
    pub enabled: bool,
    pub source: EnvironmentRuleSource,
    #[schema(required = true)]
    pub editable_key: Option<String>,
}

/// The family of facts and decisions described by a published rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CatalogRuleKind {
    Access,
    Detection,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RuleCatalogSummary {
    pub metadata: capsem_config::catalogs::CatalogEntryMetadata,
    pub kind: CatalogRuleKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RuleCatalogListResponse {
    pub catalog: super::CatalogSnapshot,
    pub rules: Vec<RuleCatalogSummary>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RuleCatalogDetailResponse {
    pub selection: super::EnvironmentCatalogPin,
    pub metadata: capsem_config::catalogs::CatalogEntryMetadata,
    /// Typed inputs available when selecting this version.
    pub parameters: std::collections::BTreeMap<String, capsem_config::catalogs::CatalogRuleParameter>,
    /// Published, validated rule template with parameter placeholders intact.
    pub definition: capsem_config::catalogs::RuleCatalogDefinition,
}

impl std::fmt::Debug for RuleCatalogDetailResponse {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RuleCatalogDetailResponse")
            .field("rule_id", &self.selection.id)
            .field("parameter_count", &self.parameters.len())
            .finish_non_exhaustive()
    }
}
