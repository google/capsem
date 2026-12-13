//! One explicitly exported login result. It never enters terminal or ledger traffic.
use capsem_crypto::secrets::Zeroizing;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub const MAX_LOGIN_MATERIAL_BYTES: usize = 4096;
pub const LOGIN_TICKET_LENGTH: usize = 64;
pub const LOGIN_TIMEOUT_SECONDS: u64 = 300;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LoginTicket(String);

impl LoginTicket {
    pub fn new(value: String) -> Result<Self, &'static str> {
        let ticket = Self(value);
        ticket.validate()?;
        Ok(ticket)
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if self.0.len() != LOGIN_TICKET_LENGTH
            || !self
                .0
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err("invalid credential login ticket");
        }
        Ok(())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for LoginTicket {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("<credential login ticket>")
    }
}

#[derive(Clone)]
pub struct LoginMaterial(Zeroizing<String>);

impl LoginMaterial {
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl Serialize for LoginMaterial {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for LoginMaterial {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Zeroizing::new(String::deserialize(deserializer)?);
        if value.is_empty() || value.len() > MAX_LOGIN_MATERIAL_BYTES || value.chars().any(char::is_control) {
            return Err(serde::de::Error::custom("invalid credential login material"));
        }
        Ok(Self(value))
    }
}

impl std::fmt::Debug for LoginMaterial {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("<credential login material>")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialLoginSubmission {
    pub ticket: LoginTicket,
    pub value: LoginMaterial,
}

#[cfg(test)]
mod tests;
