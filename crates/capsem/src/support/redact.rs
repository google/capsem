//! Redactor for support bundles. Strips secrets so a bundle can be
//! attached to a public bug report without leaking credentials.
//!
//! Five rules, in order:
//!
//! 1. **TOML/JSON keys named like a secret**: `(?i)(token|secret|api[_-]?key
//!    |password|authorization|gateway[_-]?token|github[_-]?token|credential
//!    |private[_-]?key)` -> value replaced with `<redacted>`.
//! 2. **Authorization headers in log/config lines**: `Authorization:\s*(Bearer
//!    |Basic|Token)\s+\S+` -> `Authorization: <scheme> <redacted>`.
//! 3. **Provider key prefixes**: `sk-...`, `AIza...`, `xox[baprs]-...`,
//!    `gh[pousr]_...`, `github_pat_...` -> `<redacted-key>`.
//! 4. **Home-directory paths**: `/Users/<x>/`, `/home/<x>/` -> `~/`. Not
//!    secret per se, but reduces noise + identifies the reporter less
//!    than necessary.
//! 5. The MITM CA fingerprint is exempt (it IS a fingerprint, not the
//!    cert), but the cert itself is never bundled.
//!
//! `--no-redact` flips the redactor to a passthrough.

use std::sync::OnceLock;

use regex::bytes::Regex as ByteRegex;
use regex::Regex;

/// Redact recognized credentials without decoding unrelated binary bytes.
pub fn redact_line_bytes(line: &[u8]) -> Vec<u8> {
    let bearer = RE_BEARER.get_or_init(bearer_re);
    let api = RE_API_KEY.get_or_init(api_key_re);
    let home = RE_HOME_PATH.get_or_init(home_path_re);
    if !bearer.is_match(line) && !api.is_match(line) && !home.is_match(line) {
        return line.to_vec();
    }
    // Keep the matched header prefix so a JSON-shaped log line stays valid
    // JSON after redaction; only the credential itself is replaced.
    let s = bearer.replace_all(line, &b"${1}<redacted>"[..]);
    let s = api.replace_all(&s, &b"<redacted-key>"[..]);
    let s = home.replace_all(&s, &b"~/"[..]);
    s.into_owned()
}

/// Redact recognized credentials and home-directory paths in a single UTF-8 line.
pub fn redact_text(line: &str) -> String {
    let bytes = redact_line_bytes(line.as_bytes());
    String::from_utf8(bytes).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

/// Redact a whole TOML/JSON file's text. Replaces values for any line
/// whose key matches a secret-name regex with `"<redacted>"`, and passes
/// every resulting line through [`redact_text`] so inline tokens, auth
/// headers, and home-directory paths inside values or arrays are scrubbed too.
pub fn redact_config_text(text: &str) -> String {
    let key_re = RE_SECRET_KEY.get_or_init(secret_key_re);
    text.lines()
        .map(|line| {
            let line = if key_re.is_match(line) {
                // Find the `=` or `:` and replace everything after with
                // a redacted placeholder, preserving leading indent and
                // the key.
                if let Some(eq_idx) = line.find('=') {
                    format!("{}= \"<redacted>\"", &line[..eq_idx])
                } else if let Some(colon_idx) = line.find(':') {
                    format!("{}: \"<redacted>\"", &line[..colon_idx])
                } else {
                    line.to_string()
                }
            } else {
                line.to_string()
            };
            redact_text(&line)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// One-time-compiled regex slots. Compiled lazily on first call; the
// Regex crate's compile cost is non-trivial so we cache. Memoized via
// OnceLock rather than `lazy_static` to keep deps minimal.
static RE_BEARER: OnceLock<ByteRegex> = OnceLock::new();
static RE_API_KEY: OnceLock<ByteRegex> = OnceLock::new();
static RE_HOME_PATH: OnceLock<ByteRegex> = OnceLock::new();
static RE_SECRET_KEY: OnceLock<Regex> = OnceLock::new();

fn bearer_re() -> ByteRegex {
    // The header name may be quoted and the value may be quoted, because our
    // own logs are JSON: `{"Authorization": "Bearer <token>"}`. Requiring a
    // bare `Authorization:` missed exactly the shape a support bundle carries.
    // Group 1 is the prefix, kept verbatim; group 2 is the credential and
    // stops at whitespace or a quote so the surrounding JSON survives.
    ByteRegex::new("(?i)(Authorization\"?\\s*:\\s*\"?\\s*(?:Bearer|Basic|Token)\\s+)([^\\s\"]+)").unwrap()
}

fn api_key_re() -> ByteRegex {
    // sk- (Anthropic / OpenAI), AIza (Google), xox[baprs]- (Slack),
    // gh[pousr]_ (GitHub personal/OAuth/user/server/refresh tokens -- the
    // module already treats `github_token` as a secret key name, so a bare
    // one in a log line has to go too).
    // 20+ char tail is the conservative threshold to avoid eating
    // shorter unrelated strings.
    ByteRegex::new(concat!(
        "(sk-[A-Za-z0-9_\\-]{20,}",
        "|AIza[A-Za-z0-9_\\-]{20,}",
        "|xox[baprs]-[A-Za-z0-9_\\-]+",
        "|gh[pousr]_[A-Za-z0-9]{20,}",
        "|github_pat_[A-Za-z0-9_]{20,})"
    ))
    .unwrap()
}

fn home_path_re() -> ByteRegex {
    ByteRegex::new("/(?:Users|home)/[^/\\s\"]+/").unwrap()
}

fn secret_key_re() -> Regex {
    // The key keyword may be wrapped in `"..."` (JSON) or unquoted (TOML),
    // followed by optional `"` and whitespace before the `=` or `:`. A prefix
    // still names a secret (`refresh_token`, `client_secret`); a suffix does
    // not (`token_limit`, `credential_mode`).
    Regex::new("(?i)(?:\\b|\")[\\w-]*(token|secret|api[_-]?key|password|authorization|gateway[_-]?token|github[_-]?token|credential|private[_-]?key)(?:\\b|\")[\"'\\s]*[=:]")
        .unwrap()
}

#[cfg(test)]
mod tests;
