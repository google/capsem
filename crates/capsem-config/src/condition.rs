use crate::types::PolicySubject;

// Grouped alternatives compile into disjunctions. Bound their cross product
// before cloning atoms: a short imported rule can otherwise exhaust the host.
const MAX_COMPILED_CLAUSES: usize = 1024;
const MAX_COMPILED_ATOMS: usize = 16 * 1024;
/// Groups inside each other. Each level parses recursively and scans the rest
/// of the condition again.
const MAX_NESTED_GROUPS: usize = 64;

fn check_complexity(clauses: usize, atoms: usize) -> Result<(), String> {
    if clauses > MAX_COMPILED_CLAUSES || atoms > MAX_COMPILED_ATOMS {
        Err("policy condition is too complex after expanding grouped alternatives".into())
    } else {
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct CompiledCondition {
    clauses: Vec<ConditionClause>,
}

#[derive(Debug, Clone)]
struct ConditionClause {
    atoms: Vec<ConditionAtom>,
}

#[derive(Debug, Clone)]
enum ConditionAtom {
    Has {
        field: String,
    },
    StringMethod {
        field: String,
        method: StringMethod,
    },
    ContainsPii {
        field: String,
    },
    Comparison {
        field: String,
        operator: ComparisonOperator,
        expected: String,
    },
}

#[derive(Debug, Clone)]
enum StringMethod {
    Matches { regex: regex::Regex },
    Contains { expected: String },
    EndsWith { expected: String },
    StartsWith { expected: String },
}

impl CompiledCondition {
    pub(super) fn parse_with<F>(condition: &str, validate: F) -> Result<Self, String>
    where
        F: Fn(&str) -> Result<(), String>,
    {
        let clauses = parse_clauses(condition, &validate, 0)?;
        if clauses.is_empty() {
            return Err("policy condition must not be empty".into());
        }
        Ok(Self { clauses })
    }

    pub fn evaluate<S>(&self, subject: &S) -> Result<bool, String>
    where
        S: PolicySubject + ?Sized,
    {
        for clause in &self.clauses {
            let mut all_atoms_match = true;
            for atom in &clause.atoms {
                if !atom.evaluate(subject)? {
                    all_atoms_match = false;
                    break;
                }
            }
            if all_atoms_match {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether any test looks at a field `wanted` names.
    pub(crate) fn reads(&self, wanted: impl Fn(&str) -> bool) -> bool {
        self.clauses
            .iter()
            .flat_map(|clause| &clause.atoms)
            .any(|atom| wanted(atom.field()))
    }

    /// Whether every test on a field under `prefix` gives both subjects the
    /// same answer. If the subjects differ only there, so does the condition.
    pub(crate) fn tests_agree<S>(&self, prefix: &str, left: &S, right: &S) -> Result<bool, String>
    where
        S: PolicySubject + ?Sized,
    {
        for atom in self.clauses.iter().flat_map(|clause| &clause.atoms) {
            if atom.field().starts_with(prefix) && atom.evaluate(left)? != atom.evaluate(right)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether the condition holds for some value of the fields `unread` names,
    /// given what the subject says about the others.
    pub(crate) fn could_match<S>(&self, subject: &S, unread: impl Fn(&str) -> bool) -> Result<bool, String>
    where
        S: PolicySubject + ?Sized,
    {
        for clause in &self.clauses {
            let mut possible = true;
            for atom in &clause.atoms {
                if !unread(atom.field()) && !atom.evaluate(subject)? {
                    possible = false;
                    break;
                }
            }
            if possible {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn parse_clauses<F>(condition: &str, validate: &F, depth: usize) -> Result<Vec<ConditionClause>, String>
where
    F: Fn(&str) -> Result<(), String>,
{
    if depth > MAX_NESTED_GROUPS {
        return Err(format!(
            "policy condition has more than {MAX_NESTED_GROUPS} groups nested in each other"
        ));
    }
    let condition = strip_outer_grouping(condition.trim())?;
    let raw_clauses = split_disjunction(condition)?;
    if raw_clauses.len() > 1 {
        let mut clauses = Vec::new();
        for clause in raw_clauses {
            let nested = parse_clauses(clause, validate, depth + 1)?;
            check_complexity(
                clauses.len() + nested.len(),
                clauses
                    .iter()
                    .chain(&nested)
                    .map(|clause: &ConditionClause| clause.atoms.len())
                    .sum(),
            )?;
            clauses.extend(nested);
        }
        return Ok(clauses);
    }

    let raw_terms = split_conjunction(condition)?;
    if raw_terms.is_empty() {
        return Err("policy condition contains an empty CEL term".into());
    }
    let mut clauses = vec![ConditionClause { atoms: Vec::new() }];
    for term in raw_terms {
        let term = strip_outer_grouping(term.trim())?;
        if contains_top_level_operator(term, "||")? || contains_top_level_operator(term, "&&")? {
            let nested = parse_clauses(term, validate, depth + 1)?;
            check_complexity(
                clauses.len().saturating_mul(nested.len()),
                clauses
                    .iter()
                    .map(|clause| clause.atoms.len())
                    .sum::<usize>()
                    .saturating_mul(nested.len())
                    .saturating_add(
                        nested
                            .iter()
                            .map(|clause| clause.atoms.len())
                            .sum::<usize>()
                            .saturating_mul(clauses.len()),
                    ),
            )?;
            let mut expanded = Vec::new();
            for existing in &clauses {
                for nested_clause in &nested {
                    let mut atoms = existing.atoms.clone();
                    atoms.extend(nested_clause.atoms.clone());
                    expanded.push(ConditionClause { atoms });
                }
            }
            clauses = expanded;
        } else {
            let atom = ConditionAtom::parse_with(term, validate)?;
            check_complexity(
                clauses.len(),
                clauses.iter().map(|clause| clause.atoms.len()).sum::<usize>() + clauses.len(),
            )?;
            for clause in &mut clauses {
                clause.atoms.push(atom.clone());
            }
        }
    }
    Ok(clauses)
}

/// Fields that hold a host name. Events carry it lowercased and without its
/// final dot, which name the same host.
fn is_host_name(field: &str) -> bool {
    matches!(field, "http.host" | "dns.qname")
}

/// The rule's `expected` value the way an event would spell it, so a rule
/// written `API.example.com.` does not compile and then never match.
fn as_observed(field: &str, expected: String, ends_the_name: bool) -> String {
    if !is_host_name(field) {
        return expected;
    }
    let name = expected.to_ascii_lowercase();
    match name.trim_end_matches('.') {
        bare if ends_the_name && !bare.is_empty() => bare.to_string(),
        _ => name,
    }
}

/// Compiled `matches()` patterns, shared by every rule set in the process.
///
/// One sandbox launch parses the same few rules dozens of times, and compiling
/// a Unicode-aware pattern costs far more than parsing the rule around it.
/// A clone shares the program and keeps its own scratch space. Patterns come
/// from rules a caller may edit, so the table is bounded.
fn compiled_regex(pattern: &str) -> Result<regex::Regex, String> {
    static COMPILED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, regex::Regex>>> =
        std::sync::LazyLock::new(Default::default);
    const MAX_PATTERNS: usize = 256;
    if let Some(regex) = COMPILED.lock().unwrap().get(pattern) {
        return Ok(regex.clone());
    }
    let regex = regex::Regex::new(pattern).map_err(|e| format!("invalid CEL matches() regex: {e}"))?;
    let mut compiled = COMPILED.lock().unwrap();
    if compiled.len() >= MAX_PATTERNS {
        compiled.clear();
    }
    compiled.insert(pattern.to_string(), regex.clone());
    drop(compiled);
    Ok(regex)
}

impl ConditionAtom {
    fn field(&self) -> &str {
        match self {
            Self::Has { field }
            | Self::StringMethod { field, .. }
            | Self::ContainsPii { field }
            | Self::Comparison { field, .. } => field,
        }
    }

    fn parse_with<F>(atom: &str, validate: &F) -> Result<Self, String>
    where
        F: Fn(&str) -> Result<(), String>,
    {
        if let Some(inner) = atom.strip_prefix("has(").and_then(|s| s.strip_suffix(')')) {
            let field = inner.trim();
            validate(field)?;
            validate_field_name(field)?;
            return Ok(Self::Has {
                field: field.to_string(),
            });
        }

        for method in ["matches", "contains", "endsWith", "startsWith"] {
            if let Some((field, argument)) = parse_method_call(atom, method)? {
                validate(field)?;
                validate_field_name(field)?;
                let expected = parse_string_literal(argument)?;
                let expected = match method {
                    "matches" if is_host_name(field) => format!("(?i){expected}"),
                    "matches" => expected,
                    method => as_observed(field, expected, method == "endsWith"),
                };
                let method = match method {
                    "matches" => StringMethod::Matches {
                        regex: compiled_regex(&expected)?,
                    },
                    "contains" => StringMethod::Contains { expected },
                    "endsWith" => StringMethod::EndsWith { expected },
                    "startsWith" => StringMethod::StartsWith { expected },
                    _ => unreachable!("method list is exhaustive"),
                };
                return Ok(Self::StringMethod {
                    field: field.to_string(),
                    method,
                });
            }
        }

        if let Some(field) = parse_zero_arg_method_call(atom, "contains_pii")? {
            validate(field)?;
            validate_field_name(field)?;
            return Ok(Self::ContainsPii {
                field: field.to_string(),
            });
        }

        if let Some((field, operator, value)) = parse_comparison(atom)? {
            validate(field)?;
            validate_field_name(field)?;
            return Ok(Self::Comparison {
                field: field.to_string(),
                operator,
                expected: as_observed(field, parse_string_literal(value)?, true),
            });
        }

        Err(format!("unsupported CEL condition term: {atom}"))
    }

    fn evaluate<S>(&self, subject: &S) -> Result<bool, String>
    where
        S: PolicySubject + ?Sized,
    {
        match self {
            Self::Has { field } => Ok(subject.get_policy_field(field).is_some()),
            Self::StringMethod { field, method } => {
                let Some(actual) = subject
                    .get_policy_field(field)
                    .and_then(|value| value.as_string().map(str::to_owned))
                else {
                    return Ok(false);
                };
                Ok(match method {
                    StringMethod::Matches { regex } => regex.is_match(&actual),
                    StringMethod::Contains { expected } => actual.contains(expected),
                    StringMethod::EndsWith { expected } => actual.ends_with(expected),
                    StringMethod::StartsWith { expected } => actual.starts_with(expected),
                })
            }
            Self::ContainsPii { field } => {
                let Some(actual) = subject
                    .get_policy_field(field)
                    .and_then(|value| value.as_string().map(str::to_owned))
                else {
                    return Ok(false);
                };
                Ok(looks_like_pii(&actual))
            }
            Self::Comparison {
                field,
                operator,
                expected,
            } => {
                let Some(actual) = subject
                    .get_policy_field(field)
                    .and_then(|value| value.as_string().map(str::to_owned))
                else {
                    return Ok(false);
                };
                let matches = actual == *expected;
                Ok(match operator {
                    ComparisonOperator::Eq => matches,
                    ComparisonOperator::NotEq => !matches,
                })
            }
        }
    }
}

pub(crate) fn validate_condition_with<F>(condition: &str, validate: F) -> Result<(), String>
where
    F: Fn(&str) -> Result<(), String>,
{
    CompiledCondition::parse_with(condition, validate).map(|_| ())
}

pub(crate) fn evaluate_condition_with<S, F>(condition: &str, subject: &S, validate: F) -> Result<bool, String>
where
    S: PolicySubject + ?Sized,
    F: Fn(&str) -> Result<(), String>,
{
    CompiledCondition::parse_with(condition, validate)?.evaluate(subject)
}

fn split_disjunction(condition: &str) -> Result<Vec<&str>, String> {
    split_top_level_operator(condition, "||")
}

fn split_conjunction(condition: &str) -> Result<Vec<&str>, String> {
    split_top_level_operator(condition, "&&")
}

fn contains_top_level_operator(condition: &str, operator: &str) -> Result<bool, String> {
    Ok(split_top_level_operator(condition, operator)?.len() > 1)
}

fn split_top_level_operator<'a>(condition: &'a str, operator: &str) -> Result<Vec<&'a str>, String> {
    let mut atoms = Vec::new();
    let mut start = 0;
    let mut quote = None;
    let mut escaped = false;
    let mut paren_depth = 0usize;
    let bytes = condition.as_bytes();
    let operator_bytes = operator.as_bytes();
    let mut i = 0;

    // Scanned byte-wise on purpose: every byte this loop reacts to is ASCII, and
    // a UTF-8 continuation byte never collides with ASCII, so a multi-byte
    // character is skipped harmlessly. Slicing `condition` at `i` instead would
    // panic the moment a rule condition carried a non-ASCII character.
    while i < bytes.len() {
        let ch = bytes[i] as char;
        if let Some(active_quote) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == active_quote {
                quote = None;
            }
            i += 1;
            continue;
        }

        match ch {
            '\'' | '"' => quote = Some(ch),
            '(' => paren_depth += 1,
            ')' => {
                paren_depth = paren_depth
                    .checked_sub(1)
                    .ok_or_else(|| "policy condition has unmatched ')'".to_string())?;
            }
            _ if paren_depth == 0 && bytes[i..].starts_with(operator_bytes) => {
                let atom = condition[start..i].trim();
                if atom.is_empty() {
                    return Err("policy condition contains an empty CEL term".into());
                }
                atoms.push(atom);
                i += operator.len();
                start = i;
                continue;
            }
            _ => {}
        }
        i += 1;
    }

    if quote.is_some() {
        return Err("policy condition has an unterminated string literal".into());
    }
    if paren_depth != 0 {
        return Err("policy condition has unmatched '('".into());
    }

    let atom = condition[start..].trim();
    if atom.is_empty() {
        return Err("policy condition contains an empty CEL term".into());
    }
    atoms.push(atom);
    Ok(atoms)
}

fn strip_outer_grouping(mut value: &str) -> Result<&str, String> {
    loop {
        let trimmed = value.trim();
        if !(trimmed.starts_with('(') && trimmed.ends_with(')')) {
            return Ok(trimmed);
        }
        if outer_parens_wrap(trimmed)? {
            value = &trimmed[1..trimmed.len() - 1];
        } else {
            return Ok(trimmed);
        }
    }
}

fn outer_parens_wrap(value: &str) -> Result<bool, String> {
    let mut quote = None;
    let mut escaped = false;
    let mut paren_depth = 0usize;
    let bytes = value.as_bytes();

    for (index, byte) in bytes.iter().enumerate() {
        let ch = *byte as char;
        if let Some(active_quote) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == active_quote {
                quote = None;
            }
            continue;
        }

        match ch {
            '\'' | '"' => quote = Some(ch),
            '(' => paren_depth += 1,
            ')' => {
                paren_depth = paren_depth
                    .checked_sub(1)
                    .ok_or_else(|| "policy condition has unmatched ')'".to_string())?;
                if paren_depth == 0 && index != bytes.len() - 1 {
                    return Ok(false);
                }
            }
            _ => {}
        }
    }
    if quote.is_some() {
        return Err("policy condition has an unterminated string literal".into());
    }
    if paren_depth != 0 {
        return Err("policy condition has unmatched '('".into());
    }
    Ok(true)
}

fn parse_method_call<'a>(atom: &'a str, method: &str) -> Result<Option<(&'a str, &'a str)>, String> {
    let needle = format!(".{method}(");
    let Some(index) = atom.find(&needle) else {
        return Ok(None);
    };
    let field = atom[..index].trim();
    let rest = atom[index + needle.len()..].trim();
    let Some(argument) = rest.strip_suffix(')') else {
        return Err(format!("CEL {method}() call is missing ')'"));
    };
    if field.is_empty() {
        return Err(format!("CEL {method}() call is missing its receiver"));
    }
    Ok(Some((field, argument.trim())))
}

fn parse_zero_arg_method_call<'a>(atom: &'a str, method: &str) -> Result<Option<&'a str>, String> {
    let needle = format!(".{method}(");
    let Some(index) = atom.find(&needle) else {
        return Ok(None);
    };
    let field = atom[..index].trim();
    let rest = atom[index + needle.len()..].trim();
    if rest != ")" {
        return Err(format!("CEL {method}() does not accept arguments"));
    }
    if field.is_empty() {
        return Err(format!("CEL {method}() call is missing its receiver"));
    }
    Ok(Some(field))
}

/// Compiled once. `contains_pii()` runs per security event, so building this
/// regex inside the call put regex compilation on the enforcement hot path.
static SSN_PATTERN: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"\b\d{3}-\d{2}-\d{4}\b").expect("PII regex is valid"));

fn looks_like_pii(value: &str) -> bool {
    value.contains('@') || SSN_PATTERN.is_match(value)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ComparisonOperator {
    Eq,
    NotEq,
}

fn parse_comparison(atom: &str) -> Result<Option<(&str, ComparisonOperator, &str)>, String> {
    if let Some(index) = find_operator(atom, "==")? {
        return Ok(Some((
            atom[..index].trim(),
            ComparisonOperator::Eq,
            atom[index + 2..].trim(),
        )));
    }
    if let Some(index) = find_operator(atom, "!=")? {
        return Ok(Some((
            atom[..index].trim(),
            ComparisonOperator::NotEq,
            atom[index + 2..].trim(),
        )));
    }
    Ok(None)
}

fn find_operator(atom: &str, operator: &str) -> Result<Option<usize>, String> {
    let mut quote = None;
    let mut escaped = false;
    let bytes = atom.as_bytes();
    let operator = operator.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let ch = bytes[i] as char;
        if let Some(active_quote) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == active_quote {
                quote = None;
            }
            i += 1;
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            i += 1;
            continue;
        }
        if bytes[i..].starts_with(operator) {
            return Ok(Some(i));
        }
        i += 1;
    }

    if quote.is_some() {
        return Err("policy condition has an unterminated string literal".into());
    }
    Ok(None)
}

/// A field name must be present and shaped like a dotted path; `has()` or
/// `== "x"` with nothing in front compiled to an atom that could never match.
fn validate_field_name(field: &str) -> Result<(), String> {
    if field.is_empty() {
        return Err("policy condition names an empty field".into());
    }
    if field.split('.').any(|segment| segment.is_empty())
        || !field
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '.')
    {
        return Err(format!("policy condition field {field:?} is not a dotted identifier"));
    }
    Ok(())
}

/// Decode one quoted CEL string literal.
///
/// Rule generators emit JSON-escaped literals and rule authors write CEL
/// escapes; both must compare against the decoded value, or a rule whose value
/// holds a quote, a backslash, or a newline compiles and never matches. Only
/// the escapes that JSON, CEL and the regex engine all read the same way are
/// decoded: `\\ \" \' \/ \n \t \r \xHH \uHHHH \UHHHHHHHH`. Every other
/// backslash sequence is kept verbatim, because the shipped rules write regex
/// classes as `\.` and `\d` inside `matches()` literals and a regex reads
/// `\b` as a word boundary, not a backspace. So `"\\."` and `"\."` both reach
/// the regex engine as `\.`.
fn parse_string_literal(value: &str) -> Result<String, String> {
    let mut chars = value.trim().chars();
    let quote = match chars.next() {
        Some(quote @ ('\'' | '"')) => quote,
        _ => return Err("CEL comparison value must be a string literal".into()),
    };

    let mut out = String::new();
    while let Some(ch) = chars.next() {
        if ch == quote {
            if !chars.as_str().trim().is_empty() {
                return Err("CEL string literal has trailing content".into());
            }
            return Ok(out);
        }
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        let Some(escape) = chars.next() else { break };
        let decoded = match escape {
            '\\' | '"' | '\'' | '/' => escape,
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            'x' => char_from_code(take_hex(&mut chars, 2)?)?,
            'u' => {
                let code = take_hex(&mut chars, 4)?;
                if (0xD800..=0xDBFF).contains(&code) {
                    if chars.next() != Some('\\') || chars.next() != Some('u') {
                        return Err("CEL string literal has a lone high surrogate escape".into());
                    }
                    let low = take_hex(&mut chars, 4)?;
                    if !(0xDC00..=0xDFFF).contains(&low) {
                        return Err("CEL string literal has an invalid surrogate pair escape".into());
                    }
                    char_from_code(0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00))?
                } else {
                    char_from_code(code)?
                }
            }
            'U' => char_from_code(take_hex(&mut chars, 8)?)?,
            other => {
                out.push('\\');
                other
            }
        };
        out.push(decoded);
    }

    Err("policy condition has an unterminated string literal".into())
}

fn take_hex(chars: &mut std::str::Chars<'_>, count: usize) -> Result<u32, String> {
    let mut code = 0u32;
    for _ in 0..count {
        let digit = chars
            .next()
            .and_then(|ch| ch.to_digit(16))
            .ok_or_else(|| format!("CEL string literal escape needs {count} hex digits"))?;
        code = code * 16 + digit;
    }
    Ok(code)
}

fn char_from_code(code: u32) -> Result<char, String> {
    char::from_u32(code).ok_or_else(|| format!("CEL string literal escape U+{code:04X} is not a character"))
}

#[cfg(test)]
mod tests;
