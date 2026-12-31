//! Shared compiled rule evaluation; observations carry no access action.
use super::plain_path::PlainPath;
use super::*;

impl SecurityRuleSet {
    pub fn new(rules: Vec<CompiledSecurityRule>) -> Self {
        Self::with_observations(rules, Vec::new())
    }

    /// Observations share compiled matching, but cannot enter action selection.
    pub fn with_observations(
        mut rules: Vec<CompiledSecurityRule>,
        mut observations: Vec<CompiledEnvironmentDetectionRule>,
    ) -> Self {
        rules.sort_by(|left, right| {
            left.priority
                .cmp(&right.priority)
                .then_with(|| left.rule_id.cmp(&right.rule_id))
        });
        observations.sort_by(|left, right| left.rule_id.cmp(&right.rule_id));
        Self { rules, observations }
    }

    pub fn compile_profile(profile: &SecurityRuleProfile, source: SecurityRuleSource) -> Result<Self, String> {
        profile.compile(source).map(Self::new)
    }

    pub fn rules(&self) -> &[CompiledSecurityRule] {
        &self.rules
    }

    pub fn observations(&self) -> &[CompiledEnvironmentDetectionRule] {
        &self.observations
    }

    /// Whether no rule can tell two subjects apart that differ only in the
    /// fields under `prefix`.
    pub fn treats_alike<S>(&self, prefix: &str, left: &S, right: &S) -> Result<bool, String>
    where
        S: PolicySubject + ?Sized,
    {
        let rules = self
            .rules
            .iter()
            .filter(|rule| rule.enabled)
            .map(|rule| &rule.compiled_condition);
        let observations = self
            .observations
            .iter()
            .filter(|rule| rule.enabled)
            .map(|rule| rule.compiled_condition());
        for condition in rules.chain(observations) {
            if !condition.tests_agree(prefix, left, right)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether a block or ask rule looks at `field`.
    pub fn restricts_on(&self, field: &str) -> bool {
        self.rules.iter().any(|rule| {
            rule.enabled
                && matches!(rule.action, SecurityRuleAction::Ask | SecurityRuleAction::Block)
                && rule.compiled_condition.reads(|read| read == field)
        })
    }

    /// The block or ask rule that might apply if the fields `unread` names had
    /// been seen in full. `None` when a rule ahead of it already decides.
    pub fn undecided<S>(
        &self,
        subject: &S,
        unread: impl Fn(&str) -> bool,
    ) -> Result<Option<&CompiledSecurityRule>, String>
    where
        S: PolicySubject + ?Sized,
    {
        if let Some(plain) = PlainPath::of(subject) {
            if let Some(rule) = self.undecided_as_spelled(&plain, &unread)? {
                return Ok(Some(rule));
            }
        }
        self.undecided_as_spelled(subject, &unread)
    }

    fn undecided_as_spelled<S>(
        &self,
        subject: &S,
        unread: &impl Fn(&str) -> bool,
    ) -> Result<Option<&CompiledSecurityRule>, String>
    where
        S: PolicySubject + ?Sized,
    {
        for rule in self.rules.iter().filter(|rule| rule.enabled) {
            let restricts = match rule.action {
                SecurityRuleAction::Ask | SecurityRuleAction::Block => true,
                SecurityRuleAction::Allow => false,
                SecurityRuleAction::Preprocess | SecurityRuleAction::Rewrite | SecurityRuleAction::Postprocess => {
                    continue
                }
            };
            if rule.matches_security_event(subject)? {
                return Ok(None);
            }
            if restricts && rule.compiled_condition.could_match(subject, unread)? {
                return Ok(Some(rule));
            }
        }
        Ok(None)
    }

    /// Whether a block or ask rule that tests `http.status` may decide this
    /// response, of which everything but the body is known. A rule ahead of it
    /// that decides settles the answer, as it does in [`Self::evaluate`].
    pub fn status_rule_may_apply<S>(&self, head: &S) -> Result<bool, String>
    where
        S: PolicySubject + ?Sized,
    {
        if let Some(plain) = PlainPath::of(head) {
            if self.status_rule_may_apply_as_spelled(&plain)? {
                return Ok(true);
            }
        }
        self.status_rule_may_apply_as_spelled(head)
    }

    fn status_rule_may_apply_as_spelled<S>(&self, head: &S) -> Result<bool, String>
    where
        S: PolicySubject + ?Sized,
    {
        for rule in self.rules.iter().filter(|rule| rule.enabled) {
            match rule.action {
                SecurityRuleAction::Ask | SecurityRuleAction::Block => {
                    let condition = &rule.compiled_condition;
                    if condition.reads(|field| field == "http.status")
                        && condition.could_match(head, |field| field == "http.body")?
                    {
                        return Ok(true);
                    }
                }
                SecurityRuleAction::Allow => {}
                SecurityRuleAction::Preprocess | SecurityRuleAction::Rewrite | SecurityRuleAction::Postprocess => {
                    continue
                }
            }
            if rule.matches_security_event(head)? {
                return Ok(false);
            }
        }
        Ok(false)
    }

    /// Match every rule. A path can be spelled so that a rule misses it and the
    /// server does not, such as `//admin` or `/%61dmin`. Such a request is
    /// judged as sent and as the server may read it, and the stricter verdict
    /// holds, so a second spelling never loosens what a rule says of the first.
    pub fn evaluate<S>(&self, subject: &S) -> Result<SecurityRuleEvaluation<'_>, String>
    where
        S: PolicySubject + ?Sized,
    {
        let sent = self.evaluate_as_spelled(subject)?;
        let Some(plain) = PlainPath::of(subject) else {
            return Ok(sent);
        };
        let plain = self.evaluate_as_spelled(&plain)?;
        let (mut strict, other) = if plain.strictness() > sent.strictness() {
            (plain, sent)
        } else {
            (sent, plain)
        };
        // What only the other spelling matched is still recorded and detected.
        // Behind the first deciding rule, it decides nothing.
        for rule in other.matched_rules {
            if !strict.matched_rules.iter().any(|known| known.rule_id == rule.rule_id) {
                strict.matched_rules.push(rule);
            }
        }
        for rule in other.observations {
            if !strict.observations.iter().any(|known| known.rule_id == rule.rule_id) {
                strict.observations.push(rule);
            }
        }
        Ok(strict)
    }

    fn evaluate_as_spelled<S>(&self, subject: &S) -> Result<SecurityRuleEvaluation<'_>, String>
    where
        S: PolicySubject + ?Sized,
    {
        let mut matched_rules = Vec::new();
        for rule in &self.rules {
            if !rule.enabled {
                continue;
            }
            if rule.matches_security_event(subject)? {
                matched_rules.push(rule);
            }
        }
        let mut observations = Vec::new();
        for observation in &self.observations {
            if observation.evaluate(subject)?.is_some() {
                observations.push(observation);
            }
        }
        Ok(SecurityRuleEvaluation {
            matched_rules,
            observations,
        })
    }
}

impl<'a> SecurityRuleEvaluation<'a> {
    /// How much the deciding rule, the first that allows, asks or blocks, holds back.
    fn strictness(&self) -> u8 {
        self.matched_rules
            .iter()
            .find_map(|rule| match rule.action {
                SecurityRuleAction::Allow => Some(0),
                SecurityRuleAction::Ask => Some(1),
                SecurityRuleAction::Block => Some(2),
                SecurityRuleAction::Preprocess | SecurityRuleAction::Rewrite | SecurityRuleAction::Postprocess => None,
            })
            .unwrap_or(0)
    }

    pub fn observations(&self) -> &[&'a CompiledEnvironmentDetectionRule] {
        &self.observations
    }

    pub fn matched_rules(&self) -> &[&'a CompiledSecurityRule] {
        &self.matched_rules
    }

    pub fn detections(&self) -> Vec<&'a CompiledSecurityRule> {
        self.matched_rules
            .iter()
            .copied()
            .filter(|rule| rule.detection_level.is_some())
            .collect()
    }

    pub fn rules_for_action(&self, action: SecurityRuleAction) -> Vec<&'a CompiledSecurityRule> {
        self.matched_rules
            .iter()
            .copied()
            .filter(|rule| rule.action == action)
            .collect()
    }

    pub fn preprocess_rules(&self) -> Vec<&'a CompiledSecurityRule> {
        self.matched_rules
            .iter()
            .copied()
            .filter(|rule| {
                matches!(
                    rule.action,
                    SecurityRuleAction::Preprocess | SecurityRuleAction::Rewrite
                )
            })
            .collect()
    }

    pub fn postprocess_rules(&self) -> Vec<&'a CompiledSecurityRule> {
        self.rules_for_action(SecurityRuleAction::Postprocess)
    }

    pub fn enforcement_rules(&self) -> Vec<&'a CompiledSecurityRule> {
        self.matched_rules
            .iter()
            .copied()
            .filter(|rule| {
                matches!(
                    rule.action,
                    SecurityRuleAction::Allow | SecurityRuleAction::Ask | SecurityRuleAction::Block
                )
            })
            .collect::<Vec<_>>()
    }
}
