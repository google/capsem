//! Compile-time hash of normalized protocol syntax.
//!
//! Rust parsing removes comments, token rendering normalizes formatting, and
//! only type/constant declarations enter the digest. Documentation, rustfmt,
//! and implementation-only edits therefore do not make compatible binaries
//! refuse each other. Serde attributes, field names, variants and framing
//! constants remain in the token stream and change the hash.

#[path = "build/agent_access_limits.rs"]
mod agent_access_limits;
#[path = "build/approval_limits.rs"]
mod approval_limits;
#[path = "build/catalog_limits.rs"]
mod catalog_limits;
#[path = "build/environment_limits.rs"]
mod environment_limits;
#[path = "build/runtime_limits.rs"]
mod runtime_limits;
#[path = "build/update_limits.rs"]
mod update_limits;

use quote::ToTokens;
use syn::visit_mut::VisitMut;

struct StripDocs;

impl VisitMut for StripDocs {
    fn visit_attributes_mut(&mut self, attributes: &mut Vec<syn::Attribute>) {
        attributes.retain(|attribute| !attribute.path().is_ident("doc"));
        for attribute in attributes {
            syn::visit_mut::visit_attribute_mut(self, attribute);
        }
    }
}

fn main() {
    let files = [
        "lib.rs",
        "ipc.rs",
        "terminal.rs",
        "browser.rs",
        "stream.rs",
        "handshake.rs",
        "router.rs",
        "exec_stream.rs",
        "credential_login.rs",
        "dns_session.rs",
        "approval.rs",
    ];
    write_hash("schema_hash.txt", &files);
    write_hash("ledger_schema_hash.txt", &["ledger.rs", "ledger_control.rs"]);
    write_hash(
        "proxy_schema_hash.txt",
        &[
            "proxy_control.rs",
            "proxy_credentials.rs",
            "proxy_policy.rs",
            "approval.rs",
            "upstream_grant.rs",
            "upstream_grant/request.rs",
        ],
    );
    runtime_limits::write_runtime_limits();
}

fn write_hash(output: &str, files: &[&str]) {
    // A non-security cohort fingerprint. The existing handshake field is u64,
    // so the crypto-owned XXH3-128 result is truncated only at that wire boundary.
    let mut hash = capsem_crypto::xxh3::Hasher::new();

    for f in files {
        let path = format!("src/{f}");
        let source = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("schema hash: read {path}: {error}"));
        let mut syntax = syn::parse_file(&source).unwrap_or_else(|error| panic!("schema hash: parse {path}: {error}"));
        StripDocs.visit_file_mut(&mut syntax);
        for item in syntax.items {
            if matches!(
                &item,
                syn::Item::Const(_)
                    | syn::Item::Enum(_)
                    | syn::Item::Static(_)
                    | syn::Item::Struct(_)
                    | syn::Item::Type(_)
                    | syn::Item::Union(_)
            ) {
                hash.update(item.into_token_stream().to_string().as_bytes());
            }
        }
        println!("cargo:rerun-if-changed={path}");
    }

    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR not set");
    std::fs::write(format!("{out_dir}/{output}"), format!("{}u64", hash.finalize() as u64))
        .expect("schema hash: write generated constant");
}
