//! The address a request reaches, as rules see it.
use std::net::IpAddr;

use super::*;
use crate::net::upstream_address::is_public_address;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct IpSecurityEvent {
    pub value: Option<String>,
    pub version: Option<String>,
}

impl IpSecurityEvent {
    pub fn new(address: IpAddr) -> Self {
        Self {
            value: Some(address.to_string()),
            version: Some(if address.is_ipv4() { "4" } else { "6" }.into()),
        }
    }

    pub(super) fn get(&self, field: &str) -> Option<PolicySubjectValue<'_>> {
        match field {
            "valid" => Some(PolicySubjectValue::Bool(true)),
            "value" => borrowed_string(self.value.as_deref()),
            "version" => borrowed_string(self.version.as_deref()),
            // Read from the value, so no event can carry the two in
            // disagreement. A value that is not an address is not public.
            "public" => self
                .value
                .as_deref()
                .map(|value| PolicySubjectValue::Bool(value.parse().is_ok_and(is_public_address))),
            _ => None,
        }
    }
}
