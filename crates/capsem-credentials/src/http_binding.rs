use hyper::header::HeaderName;
use url::{Origin, Url};

pub use capsem_api::HttpCredentialPlacement;

/// An exact HTTPS origin and placement for a host-owned credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpCredentialBinding {
    origin: Origin,
    placement: HttpCredentialPlacement,
}

impl HttpCredentialBinding {
    pub fn new(origin: &str, placement: HttpCredentialPlacement) -> Result<Self, &'static str> {
        let (_, authority) = origin.split_once("://").ok_or("invalid credential origin")?;
        let authority = authority.strip_suffix('/').unwrap_or(authority);
        if authority.is_empty()
            || authority
                .bytes()
                .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace() || b"/\\?#@".contains(&byte))
        {
            return Err("credential origin must contain only an HTTPS authority");
        }
        let url = parse_https_destination(origin).ok_or("invalid credential origin")?;
        let placement = match placement {
            HttpCredentialPlacement::Header(name) => {
                let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| "invalid credential header")?;
                HttpCredentialPlacement::Header(name.as_str().to_owned())
            }
            HttpCredentialPlacement::Query(name)
                if !name.is_empty()
                    && name.len() <= 256
                    && name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte)) =>
            {
                HttpCredentialPlacement::Query(name)
            }
            HttpCredentialPlacement::Query(_) => return Err("invalid credential query parameter"),
        };
        Ok(Self {
            origin: url.origin(),
            placement,
        })
    }

    pub fn permits(&self, url: &Url, placement: &HttpCredentialPlacement) -> bool {
        self.origin == url.origin() && &self.placement == placement
    }

    pub fn origin(&self) -> String {
        self.origin.ascii_serialization()
    }

    pub fn placement(&self) -> &HttpCredentialPlacement {
        &self.placement
    }
}

pub(crate) fn parse_https_destination(destination: &str) -> Option<Url> {
    let url = Url::parse(destination).ok()?;
    (url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

#[cfg(test)]
mod tests;
