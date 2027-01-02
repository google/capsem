//! Rule rows: which rules matched an event, and the decision they record.
//!
//! A row's `decision.effective` is the outcome that was enforced. A caller
//! that enforces the rule's decision gets it recorded; a caller recording an
//! event whose outcome already happened keeps that outcome. The emitter
//! applied neither, and stored the default allow beside `rule_action =
//! "block"` for every blocked request (google/capsem#203).
use super::*;

#[cfg(test)]
mod tests;

/// Whether the caller enforces the rule's decision on this event.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RuleRowDecision {
    Enforced,
    AsArrived,
}

/// Write the rule rows for an event whose outcome already happened -- a file
/// the monitor saw change, a process the guest audited, a DNS answer or HTTP
/// exchange already enforced. Rows keep the event's decision as it arrived,
/// seeded by the caller from what was enforced, and never claim a block no
/// one applied.
pub async fn emit_matching_security_rules(
    db: &DbWriter,
    event_id: SecurityEventId,
    event_type: RuntimeSecurityEventType,
    rules: &SecurityRuleSet,
    event: &SecurityEvent,
    timestamp_unix_ms: i64,
) -> Result<usize, String> {
    emit_rule_rows(
        db,
        event_id,
        event_type,
        rules,
        event,
        timestamp_unix_ms,
        RuleRowDecision::AsArrived,
    )
    .await
    .map(|emission| emission.emitted)
}

/// Write the rule rows and return the decision the caller must enforce. Rows
/// record that decision, because the caller applies it.
pub async fn emit_matching_security_rules_with_decision(
    db: &DbWriter,
    event_id: SecurityEventId,
    event_type: RuntimeSecurityEventType,
    rules: &SecurityRuleSet,
    event: &SecurityEvent,
    timestamp_unix_ms: i64,
) -> Result<SecurityRuleEmission, String> {
    emit_rule_rows(
        db,
        event_id,
        event_type,
        rules,
        event,
        timestamp_unix_ms,
        RuleRowDecision::Enforced,
    )
    .await
}

/// `emit_matching_security_rules` on a thread that may block.
pub fn emit_matching_security_rules_blocking(
    db: &DbWriter,
    event_id: SecurityEventId,
    event_type: RuntimeSecurityEventType,
    rules: &SecurityRuleSet,
    event: &SecurityEvent,
    timestamp_unix_ms: i64,
) -> Result<usize, String> {
    emit_rule_rows_blocking(
        db,
        event_id,
        event_type,
        rules,
        event,
        timestamp_unix_ms,
        RuleRowDecision::AsArrived,
    )
    .map(|emission| emission.emitted)
}

/// `emit_matching_security_rules_with_decision` on a thread that may block.
pub fn emit_matching_security_rules_with_decision_blocking(
    db: &DbWriter,
    event_id: SecurityEventId,
    event_type: RuntimeSecurityEventType,
    rules: &SecurityRuleSet,
    event: &SecurityEvent,
    timestamp_unix_ms: i64,
) -> Result<SecurityRuleEmission, String> {
    emit_rule_rows_blocking(
        db,
        event_id,
        event_type,
        rules,
        event,
        timestamp_unix_ms,
        RuleRowDecision::Enforced,
    )
}

async fn emit_rule_rows(
    db: &DbWriter,
    event_id: SecurityEventId,
    event_type: RuntimeSecurityEventType,
    rules: &SecurityRuleSet,
    event: &SecurityEvent,
    timestamp_unix_ms: i64,
    recorded: RuleRowDecision,
) -> Result<SecurityRuleEmission, String> {
    let (writes, emission) = rule_rows(event_id, event_type, rules, event, timestamp_unix_ms, recorded)?;
    let admitted = futures::future::join_all(writes.into_iter().map(|write| emit_security_write(db, write))).await;
    if admitted.iter().any(Option::is_none) {
        return Err(REFUSED.to_string());
    }
    Ok(emission)
}

fn emit_rule_rows_blocking(
    db: &DbWriter,
    event_id: SecurityEventId,
    event_type: RuntimeSecurityEventType,
    rules: &SecurityRuleSet,
    event: &SecurityEvent,
    timestamp_unix_ms: i64,
    recorded: RuleRowDecision,
) -> Result<SecurityRuleEmission, String> {
    let (writes, emission) = rule_rows(event_id, event_type, rules, event, timestamp_unix_ms, recorded)?;
    for write in writes {
        emit_security_write_blocking(db, write).ok_or(REFUSED)?;
    }
    Ok(emission)
}

const REFUSED: &str = "ledger refused one or more supplemental security rows";

/// The rows one event leaves, in the order the ledger takes them: the decision
/// with the event as it stood before, then every matching rule and a pending
/// ask with the event as decided. Rendering an event costs more than the rest
/// of its row, so rows that hold the same state share one rendering.
fn rule_rows(
    event_id: SecurityEventId,
    event_type: RuntimeSecurityEventType,
    rules: &SecurityRuleSet,
    event: &SecurityEvent,
    timestamp_unix_ms: i64,
    recorded: RuleRowDecision,
) -> Result<(Vec<WriteOp>, SecurityRuleEmission), String> {
    event.validate_network(event_type).map_err(|error| error.to_string())?;
    let evaluation = rules.evaluate(event)?;
    let selected_rule = selected_enforcement_rule(&evaluation);
    let mut event = event_with_rule_detections(event, &evaluation);
    let mut enforcement = security_enforcement_decision(selected_rule, &mut event);
    let mut writes = Vec::new();
    let mut rule_events = Vec::new();
    if evaluation.matched_rules().is_empty() {
        writes.extend(supplemental_evidence_write(
            event_id.clone(),
            event_type,
            &event,
            timestamp_unix_ms,
        )?);
    } else {
        let mut event_json = security_event_forensic_text(&event)?;
        if let Some(rule) = selected_rule {
            let mut decided = event.decision.clone();
            writes.push(WriteOp::SecurityDecisionEvent(security_decision_row(
                event_id.clone(),
                event_type,
                rule,
                &event,
                &mut decided,
                timestamp_unix_ms,
                event_json.clone(),
            )));
            if recorded == RuleRowDecision::Enforced && decided != event.decision {
                event.decision = decided;
                event_json = security_event_forensic_text(&event)?;
            }
        }
        for rule in evaluation.matched_rules() {
            let row = security_rule_row(
                event_id.clone(),
                event_type,
                rule,
                &event,
                timestamp_unix_ms,
                event_json.clone(),
            )?;
            trace_security_rule_match(&row, rule);
            writes.push(WriteOp::SecurityRuleEvent(row.clone()));
            rule_events.push(row);
        }
        if recorded == RuleRowDecision::Enforced && matches!(enforcement.action, SecurityEnforcementAction::Ask) {
            let rule = selected_rule.ok_or("ask enforcement decision did not carry a rule")?;
            let ask_id = SecurityEventId::new_uuid4();
            writes.push(WriteOp::SecurityAskEvent(security_ask_row(
                ask_id.clone(),
                event_id.clone(),
                event_type,
                rule,
                &event,
                timestamp_unix_ms,
                event_json,
            )?));
            enforcement.ask_id = Some(ask_id);
        }
    }
    let emission = SecurityRuleEmission {
        event_id,
        emitted: rule_events.len(),
        enforcement,
        event,
        rule_events,
    };
    Ok((writes, emission))
}

fn security_decision_row(
    event_id: SecurityEventId,
    event_type: RuntimeSecurityEventType,
    rule: &CompiledSecurityRule,
    event: &SecurityEvent,
    decision_state: &mut SecurityDecisionState,
    timestamp_unix_ms: i64,
    event_json: String,
) -> SecurityDecisionEvent {
    let requested = requested_decision_for_rule(rule.action);
    let (previous, effective) = decision_state.request(requested);
    SecurityDecisionEvent {
        timestamp_unix_ms,
        event_id: event_id.as_str().to_string(),
        event_type: event_type.as_str().to_string(),
        stage: decision_stage_for_rule(rule.action),
        actor: rule.rule_id.clone(),
        rule_id: Some(rule.rule_id.clone()),
        plugin_id: None,
        previous_decision: previous.into(),
        requested_decision: requested.into(),
        effective_decision: effective.into(),
        reason: rule.reason.clone(),
        event_json,
        trace_id: event.trace_id(),
        turn_id: event.trace_id(),
        credential_ref: event.credential_ref.clone(),
    }
}

pub fn security_rule_event(
    event_id: SecurityEventId,
    event_type: RuntimeSecurityEventType,
    rule: &CompiledSecurityRule,
    event: &SecurityEvent,
    timestamp_unix_ms: i64,
) -> Result<SecurityRuleEvent, String> {
    let event_json = security_event_forensic_text(event)?;
    security_rule_row(event_id, event_type, rule, event, timestamp_unix_ms, event_json)
}

fn security_rule_row(
    event_id: SecurityEventId,
    event_type: RuntimeSecurityEventType,
    rule: &CompiledSecurityRule,
    event: &SecurityEvent,
    timestamp_unix_ms: i64,
    event_json: String,
) -> Result<SecurityRuleEvent, String> {
    Ok(SecurityRuleEvent {
        timestamp_unix_ms,
        event_id: event_id.as_str().to_string(),
        event_type: event_type.as_str().to_string(),
        rule_id: rule.rule_id.clone(),
        rule_action: logged_rule_action(rule.action),
        detection_level: logged_detection_level(rule.detection_level),
        rule_json: serde_json::to_string(&compiled_rule_forensic_json(rule))
            .map_err(|error| format!("serialize security rule snapshot: {error}"))?,
        event_json,
        trace_id: event.trace_id(),
        turn_id: event.trace_id(),
        credential_ref: event.credential_ref.clone(),
    })
}

/// Plugin and detection evidence must not depend on an access rule matching. Reuse the
/// existing decision ledger, carrying a snapshot (not an invented transition).
fn supplemental_evidence_write(
    event_id: SecurityEventId,
    event_type: RuntimeSecurityEventType,
    event: &SecurityEvent,
    timestamp_unix_ms: i64,
) -> Result<Option<WriteOp>, String> {
    let execution = event.plugin_executions.first();
    if execution.is_none() && event.detections.is_empty() {
        return Ok(None);
    }
    // This row adds execution accounting, not another payload archive. Borrow
    // only its typed evidence instead of building a forensic JSON body copy.
    #[derive(Serialize)]
    struct Evidence<'a> {
        plugin_executions: &'a [SecurityPluginExecution],
        detections: &'a [SecurityDetectionEvent],
    }
    let evidence = Evidence {
        plugin_executions: &event.plugin_executions,
        detections: &event.detections,
    };
    let decision = event.decision.effective.into();
    Ok(Some(WriteOp::SecurityDecisionEvent(SecurityDecisionEvent {
        timestamp_unix_ms,
        event_id: event_id.as_str().into(),
        event_type: event_type.as_str().into(),
        stage: if execution.is_some() {
            capsem_logger::SecurityDecisionStage::Preprocess
        } else {
            capsem_logger::SecurityDecisionStage::Rule
        },
        actor: if execution.is_some() {
            "security.plugins"
        } else {
            "security.observations"
        }
        .into(),
        rule_id: None,
        plugin_id: execution.map(|execution| execution.plugin_id.clone()),
        previous_decision: decision,
        requested_decision: decision,
        effective_decision: decision,
        reason: Some(
            if execution.is_some() {
                "completed plugin execution snapshot"
            } else {
                "completed detection snapshot"
            }
            .into(),
        ),
        event_json: serde_json::to_string(&evidence)
            .map_err(|_| "serialize supplemental security evidence".to_string())?,
        trace_id: event.trace_id(),
        turn_id: event.trace_id(),
        credential_ref: event.credential_ref.clone(),
    })))
}
