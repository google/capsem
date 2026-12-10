//! How a matched rule becomes an enforcement decision: which rule enforces,
//! what decision it requests, and the enforcement it produces.
use super::*;

pub(super) fn requested_decision_for_rule(action: SecurityRuleAction) -> SecurityDecisionKind {
    match action {
        SecurityRuleAction::Allow
        | SecurityRuleAction::Preprocess
        | SecurityRuleAction::Rewrite
        | SecurityRuleAction::Postprocess => SecurityDecisionKind::Allow,
        SecurityRuleAction::Ask => SecurityDecisionKind::Ask,
        SecurityRuleAction::Block => SecurityDecisionKind::Block,
    }
}

pub(super) fn decision_stage_for_rule(action: SecurityRuleAction) -> LoggedSecurityDecisionStage {
    match action {
        SecurityRuleAction::Preprocess => LoggedSecurityDecisionStage::Preprocess,
        SecurityRuleAction::Rewrite => LoggedSecurityDecisionStage::Rewrite,
        SecurityRuleAction::Postprocess => LoggedSecurityDecisionStage::Postprocess,
        SecurityRuleAction::Allow | SecurityRuleAction::Ask | SecurityRuleAction::Block => {
            LoggedSecurityDecisionStage::Rule
        }
    }
}

pub(super) fn selected_enforcement_rule<'a>(
    evaluation: &'a crate::net::policy_config::SecurityRuleEvaluation<'a>,
) -> Option<&'a CompiledSecurityRule> {
    evaluation.enforcement_rules().into_iter().next()
}

/// Raise `enforcement` when a plugin stage escalates strictly above the rule's
/// current action on the escalate-only rail (`Allow < Ask < Block`).
///
/// On an actual escalation, stale rule attribution (`rule_id`, `rule_name`,
/// `ask_id`) is cleared and `reason` is replaced with a plugin-attributed
/// explanation for `boundary`. Non-escalating calls leave existing rule
/// metadata untouched.
pub(super) fn escalate_enforcement_for_plugin(
    decision: SecurityDecisionKind,
    boundary: &str,
    enforcement: &mut SecurityEnforcementDecision,
) {
    let (action, reason) = match (enforcement.action, decision) {
        (SecurityEnforcementAction::Allow, SecurityDecisionKind::Ask) => (
            SecurityEnforcementAction::Ask,
            format!("{boundary} requires plugin approval"),
        ),
        (SecurityEnforcementAction::Allow | SecurityEnforcementAction::Ask, SecurityDecisionKind::Block) => (
            SecurityEnforcementAction::Block,
            format!("{boundary} blocked by plugin"),
        ),
        _ => return,
    };
    enforcement.action = action;
    enforcement.rule_id = None;
    enforcement.rule_name = None;
    enforcement.ask_id = None;
    enforcement.reason = Some(reason);
}

/// Escalate `enforcement` to match the event's merged decision state.
pub(super) fn apply_event_decision_to_enforcement(
    event: &SecurityEvent,
    enforcement: &mut SecurityEnforcementDecision,
) {
    escalate_enforcement_for_plugin(event.decision.effective, event.event_type.as_str(), enforcement);
}

pub(super) fn requested_boundary_decision(
    rule: Option<&CompiledSecurityRule>,
    kind: RuntimeSecurityEventType,
) -> SecurityDecisionKind {
    match rule {
        Some(rule) => requested_decision_for_rule(rule.action),
        None if matches!(
            kind,
            RuntimeSecurityEventType::NetworkConnect | RuntimeSecurityEventType::NetworkProbe
        ) =>
        {
            SecurityDecisionKind::Block
        }
        None => SecurityDecisionKind::Allow,
    }
}

pub(super) fn security_enforcement_decision(
    rule: Option<&CompiledSecurityRule>,
    event: &mut SecurityEvent,
) -> SecurityEnforcementDecision {
    let Some(rule) = rule else {
        let mut decision = SecurityEnforcementDecision::allow();
        if requested_boundary_decision(None, event.event_type) == SecurityDecisionKind::Block {
            event.request_decision(SecurityDecisionKind::Block);
            decision.action = SecurityEnforcementAction::Block;
            decision.reason = Some("network operation requires an explicit allow rule".into());
        }
        return decision;
    };
    SecurityEnforcementDecision {
        action: match rule.action {
            SecurityRuleAction::Allow => SecurityEnforcementAction::Allow,
            SecurityRuleAction::Ask => SecurityEnforcementAction::Ask,
            SecurityRuleAction::Block => SecurityEnforcementAction::Block,
            SecurityRuleAction::Preprocess | SecurityRuleAction::Rewrite | SecurityRuleAction::Postprocess => {
                SecurityEnforcementAction::Allow
            }
        },
        rule_id: Some(rule.rule_id.clone()),
        rule_name: Some(rule.name.clone()),
        reason: rule.reason.clone(),
        ask_id: None,
    }
}
