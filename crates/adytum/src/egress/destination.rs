//! What an allowlist names: a host and a port, each written out.

use std::fmt;
use std::net::{IpAddr, Ipv6Addr};
use std::str::FromStr;

use super::ranges::never;
use crate::{Error, Refusal, RefusalCode};

/// Hosts that serve a model. A route to one skips every other control: a
/// call can have the provider fetch any address, and a key of the cell's
/// own carries anything out. The list is the ones Adytum knows, not every
/// one there is.
const MODEL_HOSTS: &[&str] = &[
    "ai-gateway.vercel.sh",
    "api.anthropic.com",
    "api.claude.com",
    "api.cohere.ai",
    "api.cohere.com",
    "api.deepseek.com",
    "api.fireworks.ai",
    "api.groq.com",
    "api.minimax.io",
    "api.mistral.ai",
    "api.moonshot.ai",
    "api.openai.com",
    "api.perplexity.ai",
    "api.together.ai",
    "api.together.xyz",
    "api.x.ai",
    "api.z.ai",
    "chatgpt.com",
    "claude.ai",
    "models.github.ai",
    "openrouter.ai",
    "router.huggingface.co",
];
/// Names that end so serve a model too.
const MODEL_SUFFIXES: &[&str] = &[
    ".api.anthropic.com",
    ".api.openai.com",
    ".api.x.ai",
    ".cognitiveservices.azure.com",
    ".inference.ai.azure.com",
    ".models.ai.azure.com",
    ".openai.azure.com",
    ".services.ai.azure.com",
];

/// A name or an address, as it is compared: a name in lowercase without a
/// closing dot, an address in its one shortest form.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Host {
    Name(String),
    Ip(IpAddr),
}

/// One host and one port. There is no wildcard and no default port.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Destination {
    pub host: Host,
    pub port: u16,
}

fn invalid() -> Error {
    Error::Invalid { what: "destination", rule: "a host and a port, such as example.com:443, with no wildcard, scheme or path" }
}

/// A full name of letters, digits and dashes. One label is a name on the
/// LAN, and a last label that starts with a digit is an address in a form
/// some resolvers read, such as `0x7f.1`.
fn name(text: &str) -> Option<String> {
    let text = text.strip_suffix('.').unwrap_or(text).to_ascii_lowercase();
    let label = |l: &str| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    let last = text.rsplit('.').next()?;
    let whole = text.len() <= 253 && text.contains('.') && text.split('.').all(label) && last.starts_with(|c: char| c.is_ascii_alphabetic());
    whole.then_some(text)
}

impl FromStr for Destination {
    type Err = Error;

    fn from_str(text: &str) -> Result<Destination, Error> {
        let (host, port) = text.rsplit_once(':').ok_or_else(invalid)?;
        let digits = !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit());
        let port = port.parse::<u16>().ok().filter(|p| digits && *p != 0).ok_or_else(invalid)?;
        let host = if let Some(v6) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            Host::Ip(IpAddr::V6(v6.parse::<Ipv6Addr>().map_err(|_| invalid())?).to_canonical())
        } else if let Ok(v4) = host.parse::<std::net::Ipv4Addr>() {
            Host::Ip(IpAddr::V4(v4))
        } else {
            Host::Name(name(host).ok_or_else(invalid)?)
        };
        Ok(Destination { host, port })
    }
}

impl fmt::Display for Destination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.host {
            Host::Name(name) => write!(f, "{name}:{}", self.port),
            Host::Ip(IpAddr::V4(v4)) => write!(f, "{v4}:{}", self.port),
            Host::Ip(IpAddr::V6(v6)) => write!(f, "[{v6}]:{}", self.port),
        }
    }
}

impl Destination {
    /// Why no cell reaches this, whatever its allowlist says, as far as the
    /// text shows. A name is looked at again once it is resolved.
    pub fn never(&self) -> Option<&'static str> {
        match &self.host {
            Host::Ip(ip) => never(*ip),
            Host::Name(name) => {
                let inside =
                    ["localhost", "local", "internal", "lan", "home.arpa"].iter().any(|zone| name.strip_suffix(zone).is_some_and(|rest| rest.is_empty() || rest.ends_with('.')));
                inside.then_some("a name for this machine, its network or a cloud's metadata")
            }
        }
    }

    /// Whether this is a model provider's API, as far as Adytum knows.
    pub fn is_model_api(&self) -> bool {
        let Host::Name(name) = &self.host else { return false };
        // Google serves one API under several names, such as
        // us-east5-aiplatform, aiplatform.us.rep and aiplatform.mtls.
        let google = name.strip_suffix(".googleapis.com").is_some_and(|rest| rest.split('.').any(|l| l == "generativelanguage" || l == "aiplatform" || l.ends_with("-aiplatform")));
        let amazon =
            (name.starts_with("bedrock") || name.contains(".bedrock")) && (name.ends_with(".amazonaws.com") || name.ends_with(".api.aws") || name.ends_with(".amazonaws.com.cn"));
        google || amazon || MODEL_HOSTS.contains(&name.as_str()) || MODEL_SUFFIXES.iter().any(|s| name.ends_with(s))
    }
}

/// Where a cell may connect. Empty unless told otherwise.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Allowlist {
    entries: Vec<Destination>,
}

impl Allowlist {
    /// `model_api` is the caller saying outright that the cell may reach a
    /// model provider's API; without it such an entry is refused.
    pub fn new(entries: Vec<Destination>, model_api: bool) -> Result<Allowlist, Refusal> {
        for entry in &entries {
            if let Some(why) = entry.never() {
                return Err(Refusal::new(RefusalCode::EgressNever, format!("No cell may reach {entry}: it is {why}."), "Leave it out; copy in what the cell needs from there."));
            }
            if entry.is_model_api() && !model_api {
                return Err(Refusal::new(
                    RefusalCode::EgressModelApi,
                    format!(
                        "{entry} serves a model. A call to it can have the provider fetch any address and can carry anything out, so it goes around the rest of the allowlist."
                    ),
                    "Run the agent's loop outside the cell and leave this out, or pass --allow-model-api if the cell must call a model itself.",
                ));
            }
        }
        Ok(Allowlist { entries })
    }

    pub fn allows(&self, to: &Destination) -> bool {
        self.entries.contains(to)
    }

    pub fn entries(&self) -> &[Destination] {
        &self.entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(text: &str) -> Destination {
        text.parse().unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    #[test]
    fn an_entry_names_one_host_and_one_port() {
        for bad in [
            "example.com",
            "example.com:",
            "example.com:0",
            "example.com:+443",
            "example.com:65536",
            ":443",
            "*:443",
            "*.example.com:443",
            "https://example.com:443",
            "example.com:443/path",
            "user@example.com:443",
            "example..com:443",
            "-a.example.com:443",
            "exa mple.com:443",
            "example.com\n:443",
            "::1:443",
            "[fe80::1%en0]:80",
            "printer:80",
            "2130706433:80",
            "127.1:80",
            "0x7f.1:80",
            "0177.0.0.1:80",
            "",
        ] {
            assert!(bad.parse::<Destination>().is_err(), "{bad:?}");
        }
        assert_eq!(d("Example.COM.:443"), d("example.com:443"));
        assert_eq!(d("[::ffff:1.1.1.1]:443"), d("1.1.1.1:443"));
        assert_eq!(d("[2606:4700:0::1]:443").to_string(), "[2606:4700::1]:443");
    }

    #[test]
    fn metadata_and_this_machine_are_refused_whatever_the_caller_says() {
        for bad in [
            "169.254.169.254:80",
            "[::ffff:169.254.169.254]:80",
            "[fd00:ec2::254]:80",
            "metadata.google.internal:80",
            "METADATA.google.internal.:80",
            "host.docker.internal:80",
            "host.lima.internal:8080",
            "foo.localhost:80",
            "printer.local:631",
            "192.168.1.1:80",
            "168.63.129.16:80",
        ] {
            for model_api in [false, true] {
                let refusal = Allowlist::new(vec![d("example.com:443"), d(bad)], model_api).expect_err(bad);
                assert_eq!(refusal.code, RefusalCode::EgressNever, "{bad}");
            }
        }
        assert!(Allowlist::new(vec![d("notlocal.example.com:443"), d("mylocalhost.com:443")], false).is_ok());
    }

    #[test]
    fn a_model_api_is_refused_unless_the_caller_says_it() {
        for host in [
            "api.anthropic.com",
            "API.Anthropic.com.",
            "api.openai.com",
            "eu.api.openai.com",
            "chatgpt.com",
            "api.x.ai",
            "generativelanguage.googleapis.com",
            "us-east5-aiplatform.googleapis.com",
            "aiplatform.googleapis.com",
            "aiplatform.us.rep.googleapis.com",
            "aiplatform.mtls.googleapis.com",
            "us-east5-aiplatform.mtls.googleapis.com",
            "generativelanguage.mtls.googleapis.com",
            "bedrock-runtime.us-east-1.amazonaws.com",
            "vpce-1.bedrock-runtime.us-east-1.vpce.amazonaws.com",
            "mine.openai.azure.com",
        ] {
            let entry = d(&format!("{host}:443"));
            let refusal = Allowlist::new(vec![entry.clone()], false).expect_err(host);
            assert_eq!(refusal.code, RefusalCode::EgressModelApi, "{host}");
            assert!(Allowlist::new(vec![entry.clone()], true).unwrap().allows(&entry), "{host}");
        }
        for other in ["storage.googleapis.com:443", "s3.amazonaws.com:443", "example.com:443"] {
            assert!(!d(other).is_model_api(), "{other}");
        }
    }

    #[test]
    fn the_list_is_empty_until_told_and_matches_the_port_too() {
        assert!(!Allowlist::default().allows(&d("example.com:443")));
        let list = Allowlist::new(vec![d("example.com:443")], false).unwrap();
        assert!(list.allows(&d("EXAMPLE.com:443")));
        assert!(!list.allows(&d("example.com:80")) && !list.allows(&d("www.example.com:443")));
    }
}
