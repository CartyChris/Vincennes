//! Which addresses may open where.
//!
//! This is a trust label and a scheme filter, not a sandbox: the site view has no native
//! powers to protect. It exists so that the person always sees whose page they are on, and so
//! that a page cannot make macOS open an arbitrary app.

use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Main,
    Popup,
    Frame,
    Download,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Load inside Vincennes.
    Allow,
    /// Hand to the default browser or app, after the person confirms non-web links.
    External,
    Block,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Trust {
    Venice,
    Signin,
    Other,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Decision {
    pub action: Action,
    pub trust: Trust,
    pub host: String,
}

/// Providers a "Continue with ..." button may lead to. A match is by whole host.
const SIGN_IN_HOSTS: &[&str] =
    &["accounts.google.com", "appleid.apple.com", "discord.com", "x.com", "twitter.com", "api.x.com", "api.twitter.com"];

fn is_venice(host: &str) -> bool {
    host == "venice.ai" || host.ends_with(".venice.ai")
}

pub fn decide(raw: &str, kind: Kind) -> Decision {
    let blocked = Decision { action: Action::Block, trust: Trust::None, host: String::new() };
    let Ok(url) = Url::parse(raw) else { return blocked };
    // `Url` lower-cases and punycodes hosts, so look-alikes compare as what they are.
    let host = url.host_str().unwrap_or("").trim_end_matches('.').to_owned();

    match url.scheme() {
        "about" if matches!(raw, "about:blank" | "about:srcdoc") => Decision { action: Action::Allow, trust: Trust::None, host },
        // Pages save generated images and files this way.
        "blob" | "data" if matches!(kind, Kind::Frame | Kind::Download) => Decision { action: Action::Allow, trust: Trust::None, host },
        "blob" if kind == Kind::Popup => Decision { action: Action::Allow, trust: Trust::None, host },
        "https" => {
            if !url.username().is_empty() || url.password().is_some() || host.is_empty() {
                return blocked;
            }
            let trust = if is_venice(&host) {
                Trust::Venice
            } else if SIGN_IN_HOSTS.contains(&host.as_str()) {
                Trust::Signin
            } else {
                Trust::Other
            };
            let action = match (kind, trust) {
                // A new window to an unrelated site belongs in the person's own browser.
                (Kind::Popup, Trust::Other) => Action::External,
                _ => Action::Allow,
            };
            Decision { action, trust, host }
        }
        "http" => match kind {
            // Never load plain http beside a signed-in session.
            Kind::Main | Kind::Popup => Decision { action: Action::External, trust: Trust::Other, host },
            _ => blocked,
        },
        "mailto" => Decision { action: Action::External, trust: Trust::None, host },
        // Wallet apps used by Venice's wallet sign-in. The shell asks before opening them.
        "wc" | "metamask" | "cbwallet" | "rainbow" | "phantom" if kind != Kind::Frame => {
            Decision { action: Action::External, trust: Trust::None, host }
        }
        _ => blocked,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(url: &str, kind: Kind) -> (Action, Trust) {
        let d = decide(url, kind);
        (d.action, d.trust)
    }

    #[test]
    fn venice_and_its_subdomains() {
        for u in ["https://venice.ai/", "https://VENICE.ai/chat", "https://auth.venice.ai/x", "https://venice.ai./"] {
            assert_eq!(check(u, Kind::Main), (Action::Allow, Trust::Venice), "{u}");
        }
    }

    #[test]
    fn look_alikes_are_not_venice() {
        for u in [
            "https://venice.ai.evil.example/",
            "https://evilvenice.ai/",
            "https://xn--venie-1ra.ai/",
            "https://venіce.ai/", // Cyrillic i
            "https://evil.example/venice.ai",
        ] {
            assert_eq!(decide(u, Kind::Main).trust, Trust::Other, "{u}");
        }
        assert_eq!(decide("https://venice.ai@evil.example/", Kind::Main).action, Action::Block);
        assert_eq!(decide("https://user:pw@venice.ai/", Kind::Main).action, Action::Block);
    }

    #[test]
    fn sign_in_hosts_match_whole() {
        assert_eq!(check("https://accounts.google.com/o/oauth2", Kind::Popup), (Action::Allow, Trust::Signin));
        assert_eq!(check("https://accounts.google.com.evil.example/", Kind::Popup), (Action::External, Trust::Other));
    }

    #[test]
    fn dangerous_schemes_are_blocked() {
        for u in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "vincennes-lab://abc/",
            "smb://host/share",
            "x-apple.systempreferences:",
            "ssh://h",
            "not a url",
            "about:config",
        ] {
            assert_eq!(decide(u, Kind::Main).action, Action::Block, "{u}");
        }
        assert_eq!(decide("data:text/html,<b>x", Kind::Main).action, Action::Block);
    }

    #[test]
    fn plain_http_never_loads_inside() {
        assert_eq!(decide("http://venice.ai/", Kind::Main).action, Action::External);
        assert_eq!(decide("http://venice.ai/", Kind::Frame).action, Action::Block);
    }

    #[test]
    fn other_popups_go_to_the_default_browser() {
        assert_eq!(check("https://example.com/", Kind::Popup), (Action::External, Trust::Other));
        assert_eq!(check("https://checkout.stripe.com/c", Kind::Main), (Action::Allow, Trust::Other));
    }
}
