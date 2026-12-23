//! Which addresses `GET /oauth/authorize` may send the browser back to.

use url::Url;

/// The `ALLOWED_RETURN_ADDRESSES` setting. Empty allows any web address, so
/// that a local setup needs no configuration.
#[derive(Clone, Debug, Default)]
pub struct AllowedReturnAddresses(Vec<Url>);

/// Parses the way browsers do, so the address that is checked is the one the
/// browser goes to. Only web addresses: the authorize page navigates there.
fn web_address(address: &str) -> Option<Url> {
    Url::parse(address)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
}

impl AllowedReturnAddresses {
    /// Parses a comma-separated list.
    pub fn parse(list: &str) -> Result<Self, String> {
        list.split(',')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(|entry| {
                web_address(entry)
                    .ok_or_else(|| format!("{:?} is not an http or https address", entry))
            })
            .collect::<Result<_, _>>()
            .map(AllowedReturnAddresses)
    }

    /// The address to go back to, if it is allowed. An entry without a path
    /// allows the whole site, one with a path only that page.
    pub fn check(&self, address: &str) -> Option<Url> {
        let url = web_address(address)?;
        let allowed = self.0.is_empty()
            || self.0.iter().any(|entry| {
                entry.origin() == url.origin()
                    && (entry.path() == "/" || entry.path() == url.path())
            });
        allowed.then_some(url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allows(list: &str, address: &str) -> bool {
        AllowedReturnAddresses::parse(list)
            .unwrap()
            .check(address)
            .is_some()
    }

    #[test]
    fn without_a_list_any_web_address_is_allowed_and_nothing_else() {
        assert!(allows("", "http://localhost:5173/auth/login"));
        assert!(allows(" , ", "https://panel.example.com/auth/login?a=b"));
        for address in ["javascript:void(0)", "data:text/html,hi", "/login", ""] {
            assert!(!allows("", address), "{:?}", address);
        }
    }

    #[test]
    fn an_entry_without_a_path_allows_the_whole_site() {
        let list = "http://localhost, https://panel.example.com";
        assert!(allows(list, "http://localhost/auth/login"));
        assert!(allows(list, "https://panel.example.com:443/auth/login"));
        for address in [
            "http://localhost:5173/auth/login",
            "https://localhost/auth/login",
            "http://panel.example.com/auth/login",
            "https://panel.example.com.example.org/auth/login",
            "https://panel.example.com@example.org/auth/login",
            "https://example.org\\@panel.example.com/auth/login",
        ] {
            assert!(!allows(list, address), "{:?}", address);
        }
    }

    #[test]
    fn an_entry_with_a_path_allows_only_that_page() {
        let list = "https://panel.example.com/auth/login";
        assert!(allows(list, "https://panel.example.com/auth/login?next=1"));
        assert!(!allows(list, "https://panel.example.com/auth/login/more"));
        assert!(!allows(list, "https://panel.example.com/"));
    }

    #[test]
    fn a_list_with_something_else_in_it_is_refused() {
        assert!(AllowedReturnAddresses::parse("panel.example.com").is_err());
        assert!(AllowedReturnAddresses::parse("http://localhost,ftp://example.com").is_err());
    }
}
