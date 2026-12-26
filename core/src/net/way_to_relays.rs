//! The way a node goes out to its relays: through the web proxy its environment names or past it, and which certificate authorities it trusts a relay by.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::net::IpAddr;
use std::ops::Deref;
use std::sync::Arc;

use estafette_trace::{EXEMPT_HOSTS_VARIABLES, Variable, WEB_PROXY_VARIABLES};
use iroh::dns::DnsResolver;
use iroh::endpoint::Builder;
use iroh::{RelayUrl, SecretKey};
use iroh_relay::client::ClientBuilder;
use iroh_relay::tls::CaTlsConfig;
use rustls_native_certs::CertificateResult;

/// The URL type iroh takes a proxy's address as.
type Url = <RelayUrl as Deref>::Target;

/// The one scheme a web proxy's address may have.
const WEB_PROXY_SCHEME: &str = "http";
/// What stands between a proxy's scheme and the rest of its address.
const SCHEME_SEPARATOR: &str = "://";
/// What ends the part of an address that names the user, the password, the host and the port.
const HOST_PART_ENDS: [char; 4] = ['/', '\\', '?', '#'];
/// What stands between a password and the host of an address.
const PASSWORD_END: char = '@';
/// The exempt entry that names every host.
const EVERY_HOST: &str = "*";
/// What stands between two names of a domain, and may stand around an exempt entry.
const DOMAIN_SEPARATOR: char = '.';
/// The most characters one label of a domain name has (RFC 1035, 2.3.4).
pub(crate) const LONGEST_LABEL: usize = 63;
/// What stands between an exempt network's address and the length of its prefix.
const PREFIX_SEPARATOR: char = '/';
/// What a URL, and an exempt entry that follows it, writes an IPv6 address between.
const IPV6_BRACKETS: [char; 2] = ['[', ']'];

/// The way a node goes out to its relays; the default goes past every web proxy and trusts the certificate authorities compiled in alone.
#[derive(Debug, Clone, Default)]
pub struct WayToRelays {
    web_proxy: Option<WebProxy>,
    passed_over: Vec<Variable>,
    exempt_hosts: Vec<String>,
    authorities: CaTlsConfig,
    authorities_unread: Vec<String>,
}

/// The relays a node is bound with and the way it goes out to them; the default holds no relay and goes past every web proxy.
#[derive(Debug, Clone, Default)]
pub struct WayOut {
    pub relays: Vec<RelayUrl>,
    pub way_to_relays: Arc<WayToRelays>,
}

/// The web proxy a variable of the environment names, printed without the user name and the password its address may hold.
#[derive(Clone)]
pub struct WebProxy {
    address: Url,
    variable: Variable,
}

impl fmt::Display for WebProxy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let host = self.address.host_str().unwrap_or_default();
        write!(formatter, "the web proxy {WEB_PROXY_SCHEME}://{host}")?;
        if let Some(port) = self.address.port_or_known_default() {
            write!(formatter, ":{port}")?;
        }
        write!(formatter, " that {} names", self.variable)
    }
}

impl fmt::Debug for WebProxy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

/// The variable that names the web proxy by an address that cannot be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnreadableWebProxy {
    variable: Variable,
}

impl fmt::Display for UnreadableWebProxy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "the environment variable {} names a web proxy by an address that cannot be read, not shown here since it may hold a password; such an address reads {WEB_PROXY_SCHEME}://proxy.example.com:3128",
            self.variable
        )
    }
}

impl std::error::Error for UnreadableWebProxy {}

impl WayToRelays {
    /// The way the environment names, trusting the system's certificate authorities, as they were read, beside those compiled in.
    ///
    /// # Errors
    /// `UnreadableWebProxy` when the variable that decides the web proxy holds an address that cannot be read.
    pub fn named_by(
        environment: impl Fn(Variable) -> Option<OsString>,
        system_authorities: CertificateResult,
    ) -> Result<Self, UnreadableWebProxy> {
        let mut named = WEB_PROXY_VARIABLES
            .into_iter()
            .filter_map(|variable| Some((variable, environment(variable)?)))
            .filter(|(_variable, value)| !value.is_empty());
        let mut passed_over = Vec::new();
        let web_proxy = named
            .find(|(variable, value)| {
                let is_web_proxy = names_the_web_proxy_scheme(value);
                if !is_web_proxy {
                    passed_over.push(*variable);
                }
                is_web_proxy
            })
            .map(|(variable, value)| WebProxy::at(value, variable))
            .transpose()?;
        let exempt_hosts = EXEMPT_HOSTS_VARIABLES
            .into_iter()
            .filter_map(&environment)
            .flat_map(|value| exempt_entries(&value.to_string_lossy()))
            .collect();
        Ok(Self {
            web_proxy,
            passed_over,
            exempt_hosts,
            authorities: CaTlsConfig::embedded().with_extra_roots(system_authorities.certs),
            authorities_unread: system_authorities
                .errors
                .iter()
                .map(ToString::to_string)
                .collect(),
        })
    }

    /// The variables passed over because the proxy each names is of another scheme.
    #[must_use]
    pub fn passed_over(&self) -> &[Variable] {
        &self.passed_over
    }

    /// The certificate authorities a relay is trusted by.
    #[must_use]
    pub const fn authorities(&self) -> &CaTlsConfig {
        &self.authorities
    }

    /// Why each part of the system's certificate authorities that was not read was not.
    #[must_use]
    pub fn authorities_unread(&self) -> &[String] {
        &self.authorities_unread
    }

    /// The web proxy a node with these relays reaches all of them through, none when the environment names none or exempts every one of them.
    #[must_use]
    pub fn web_proxy_to<'relay>(
        &self,
        relays: impl IntoIterator<Item = &'relay RelayUrl>,
    ) -> Option<&WebProxy> {
        let mut relays = relays.into_iter().peekable();
        let every_relay_is_exempt =
            relays.peek().is_some() && relays.all(|relay| self.is_exempt(relay));
        self.web_proxy
            .as_ref()
            .filter(|_web_proxy| !every_relay_is_exempt)
    }

    /// The builder of an endpoint with these relays, told this way to them.
    pub(super) fn taken_by(&self, builder: Builder, relays: &BTreeSet<RelayUrl>) -> Builder {
        let trusting = builder.ca_tls_config(self.authorities.clone());
        match self.web_proxy_to(relays) {
            Some(web_proxy) => trusting.proxy_url(web_proxy.address.clone()),
            None => trusting,
        }
    }

    /// Whether the environment names the relay's host among those reached without the web proxy.
    fn is_exempt(&self, relay: &RelayUrl) -> bool {
        relay.host_str().is_some_and(|host| {
            self.exempt_hosts
                .iter()
                .any(|entry| entry_names_host(entry, host))
        })
    }
}

impl WebProxy {
    /// The web proxy at the address the variable holds, with or without its scheme.
    fn at(value: OsString, variable: Variable) -> Result<Self, UnreadableWebProxy> {
        value
            .into_string()
            .ok()
            .and_then(|text| {
                let after_scheme = text
                    .split_once(SCHEME_SEPARATOR)
                    .map_or(text.as_str(), |(_scheme, rest)| rest);
                format!("{WEB_PROXY_SCHEME}{SCHEME_SEPARATOR}{after_scheme}")
                    .parse::<Url>()
                    .ok()
                    .filter(|address| {
                        !holds_a_cut_password(after_scheme)
                            && address.host_str().is_some_and(has_labels_of_a_name)
                    })
            })
            .map(|address| Self { address, variable })
            .ok_or(UnreadableWebProxy { variable })
    }
}

/// A client of the relay under the key, trusting what the TLS configuration trusts, through the web proxy when there is one.
pub(super) fn relay_client(
    relay: RelayUrl,
    key: SecretKey,
    resolver: DnsResolver,
    trust: rustls::ClientConfig,
    web_proxy: Option<&WebProxy>,
) -> ClientBuilder {
    let client = ClientBuilder::new(relay, key, resolver).tls_client_config(trust);
    match web_proxy {
        Some(web_proxy) => client.proxy_url(web_proxy.address.clone()),
        None => client,
    }
}

/// Whether each label of the host name is short enough to stand in a name, which a secret's digits are not.
pub(crate) fn has_labels_of_a_name(host: &str) -> bool {
    host.split(DOMAIN_SEPARATOR)
        .all(|label| label.len() <= LONGEST_LABEL)
}

/// Whether a character of the password ends the host's part of the address, so that a piece of the password would be read as the host's port.
fn holds_a_cut_password(address: &str) -> bool {
    address
        .split_once(HOST_PART_ENDS)
        .is_some_and(|(_host_part, rest)| rest.contains(PASSWORD_END))
}

/// Whether the address of a proxy is of the web proxy scheme, as one that names no scheme is.
fn names_the_web_proxy_scheme(address: &OsStr) -> bool {
    address
        .to_string_lossy()
        .split_once(SCHEME_SEPARATOR)
        .is_none_or(|(scheme, _rest)| scheme.eq_ignore_ascii_case(WEB_PROXY_SCHEME))
}

/// Every entry of a list of exempt hosts, which commas or blanks separate, in lower case.
fn exempt_entries(list: &str) -> Vec<String> {
    list.split(|separator: char| separator == ',' || separator.is_whitespace())
        .filter(|entry| !entry.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Whether the exempt entry names the host of a URL: every host, the host's own address or a network that holds it, or the host's own name or a domain that holds it.
fn entry_names_host(entry: &str, host: &str) -> bool {
    entry == EVERY_HOST
        || host.trim_matches(IPV6_BRACKETS).parse().map_or_else(
            |_no_address| domain_holds(entry, host),
            |address| network_holds(entry, address),
        )
}

/// Whether the domain is the name or one the name lies under.
fn domain_holds(domain: &str, name: &str) -> bool {
    let domain = domain.trim_matches(DOMAIN_SEPARATOR);
    name.trim_end_matches(DOMAIN_SEPARATOR)
        .strip_suffix(domain)
        .is_some_and(|under| under.is_empty() || under.ends_with(DOMAIN_SEPARATOR))
}

/// Whether the network, an address with or without the length of its prefix, holds the address.
fn network_holds(network: &str, address: IpAddr) -> bool {
    let (network_address, prefix_length) = network
        .split_once(PREFIX_SEPARATOR)
        .map_or((network, None), |(address, length)| (address, Some(length)));
    let Ok(network_address) = network_address.trim_matches(IPV6_BRACKETS).parse() else {
        return false;
    };
    let (network_bits, network_width) = bits_of(network_address);
    let (address_bits, address_width) = bits_of(address);
    let bits_past_the_prefix = prefix_length.map_or(Some(0), |length| {
        network_width.checked_sub(length.parse().ok()?)
    });
    network_width == address_width
        && bits_past_the_prefix.is_some_and(|past| {
            (network_bits ^ address_bits)
                .checked_shr(past)
                .unwrap_or_default()
                == 0
        })
}

/// The bits of the address as a number, with how many there are.
fn bits_of(address: IpAddr) -> (u128, u32) {
    match address {
        IpAddr::V4(address) => (u128::from(address.to_bits()), u32::BITS),
        IpAddr::V6(address) => (address.to_bits(), u128::BITS),
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::os::unix::ffi::OsStringExt;

    use super::*;
    use crate::seeded_draws::Draws;

    impl WayToRelays {
        /// The way past every web proxy that trusts the authorities given.
        pub(crate) fn trusting(authorities: CaTlsConfig) -> Self {
            Self {
                authorities,
                ..Self::default()
            }
        }
    }

    const PROPERTY_CASES: u64 = 2000;
    const PROXY_USER: &str = "planted-user";
    const PROXY_PASSWORD: &str = "planted-password";
    const PORTS_DRAWN: NonZeroUsize = NonZeroUsize::new(60_000).unwrap();
    /// The variables in the order the decision gives them.
    const SPEC_PROXY_VARIABLES: [Variable; 4] = [
        Variable::HttpsProxy,
        Variable::HttpsProxyInLowercase,
        Variable::AllProxy,
        Variable::AllProxyInLowercase,
    ];

    fn environment(variables: &[(Variable, OsString)]) -> impl Fn(Variable) -> Option<OsString> {
        |wanted| {
            variables
                .iter()
                .find(|(variable, _value)| *variable == wanted)
                .map(|(_variable, value)| value.clone())
        }
    }

    fn way_named_by(variables: &[(Variable, OsString)]) -> Result<WayToRelays, UnreadableWebProxy> {
        WayToRelays::named_by(environment(variables), CertificateResult::default())
    }

    fn relay_at(host: &str) -> RelayUrl {
        format!("https://{host}/").parse().unwrap()
    }

    #[test]
    fn session_from_what_it_is_handed_decision_8_the_first_variable_of_an_http_address_names_the_proxy_those_of_another_scheme_before_it_are_passed_over_and_no_print_holds_a_user_or_password()
     {
        for case in 0..PROPERTY_CASES {
            let mut draws = Draws::seeded(case);
            let mut variables = Vec::new();
            let mut wanted = None;
            let mut wanted_passed_over = Vec::new();
            for variable in SPEC_PROXY_VARIABLES {
                let port = draws.usize_below(PORTS_DRAWN).saturating_add(100);
                let address = format!("{PROXY_USER}:{PROXY_PASSWORD}@proxy.example:{port}");
                match draws.pick(&["unset", "empty", "of another scheme", "http"]) {
                    "unset" => {}
                    "empty" => variables.push((variable, OsString::new())),
                    "of another scheme" => {
                        let scheme = draws.pick(&["socks5", "socks5h", "SOCKS4", "https"]);
                        variables.push((variable, format!("{scheme}://{address}").into()));
                        if wanted.is_none() {
                            wanted_passed_over.push(variable);
                        }
                    }
                    _ => {
                        let scheme = draws.pick(&["http://", "HTTP://", ""]);
                        variables.push((variable, format!("{scheme}{address}").into()));
                        wanted.get_or_insert_with(|| {
                            format!(
                                "the web proxy http://proxy.example:{port} that {variable} names"
                            )
                        });
                    }
                }
            }

            let way = way_named_by(&variables).unwrap();

            let named = way
                .web_proxy_to(&[relay_at("relay.example")])
                .map(ToString::to_string);
            assert_eq!(named, wanted, "case {case}");
            assert_eq!(way.passed_over(), wanted_passed_over, "case {case}");
            let debugged = format!("{way:?}");
            assert!(!debugged.contains(PROXY_USER), "case {case}: {debugged}");
            assert!(
                !debugged.contains(PROXY_PASSWORD),
                "case {case}: {debugged}"
            );
        }
    }

    #[test]
    fn session_from_what_it_is_handed_decision_6_an_address_whose_host_no_name_can_be_is_refused_naming_the_variable_alone()
     {
        let secret = "6e7a1cdd29b0b78fd13af4c5598feff4ef2a97166e3ca6f2e4fbfccd80505bf1";
        for variable in SPEC_PROXY_VARIABLES {
            for address in [
                secret.to_owned(),
                format!("http://{secret}:3128"),
                format!("http://proxy.{secret}.example:3128"),
            ] {
                let refused = way_named_by(&[(variable, address.into())]).unwrap_err();

                assert_eq!(refused, UnreadableWebProxy { variable });
                assert!(!refused.to_string().contains(secret));
            }
            let password = format!("http://ana:{secret}@proxy.example:3128");
            way_named_by(&[(variable, password.into())]).unwrap();
        }
    }

    #[test]
    fn session_from_what_it_is_handed_decision_8_an_http_address_that_cannot_be_read_is_refused_naming_the_variable_alone()
     {
        const CHARACTERS_THAT_CUT_A_PASSWORD: [char; 4] = ['/', '\\', '?', '#'];
        let holding_a_cut_password: Vec<OsString> = CHARACTERS_THAT_CUT_A_PASSWORD
            .into_iter()
            .map(|cut| format!("{PROXY_USER}:12{cut}{PROXY_PASSWORD}@proxy.example:3128"))
            .flat_map(|address| [format!("http://{address}"), address])
            .map(OsString::from)
            .collect();
        for variable in SPEC_PROXY_VARIABLES {
            for value in [
                format!("http://{PROXY_USER}:{PROXY_PASSWORD}@proxy.example:port").into(),
                format!("{PROXY_USER}:{PROXY_PASSWORD}@proxy.example:65536").into(),
                "http://".into(),
                OsString::from_vec(b"http://proxy.example:3128/\xff".to_vec()),
            ]
            .into_iter()
            .chain(holding_a_cut_password.clone())
            {
                let refused = way_named_by(&[(variable, value)]).unwrap_err();

                assert_eq!(
                    refused.to_string(),
                    format!(
                        "the environment variable {variable} names a web proxy by an address that cannot be read, not shown here since it may hold a password; such an address reads http://proxy.example.com:3128"
                    )
                );
            }
        }
    }

    /// Hosts of relays, each with entries that name it and entries that come near and do not.
    const NAMED_AND_NOT: [(&str, &[&str], &[&str]); 5] = [
        (
            "relay.lab.example",
            &[
                "relay.lab.example",
                "RELAY.Lab.example",
                ".lab.example",
                "lab.example",
                "example",
                "lab.example.",
                "*",
            ],
            &[
                "ab.example",
                "x.relay.lab.example",
                "relay",
                "lab.example.org",
                "10.0.0.0/8",
                ".",
            ],
        ),
        (
            "10.20.30.40",
            &[
                "10.20.30.40",
                "10.20.30.40/32",
                "10.20.30.0/24",
                "10.20.24.0/21",
                "10.0.0.0/8",
                "0.0.0.0/0",
                "*",
            ],
            &[
                "10.20.30.41",
                "10.20.30.0/27",
                "10.20.16.0/21",
                "11.0.0.0/8",
                "30.40",
                ".40",
                "10.0.0.0/33",
                "10.0.0.0/x",
                "::/0",
            ],
        ),
        (
            "[2001:db8::7]",
            &[
                "2001:db8::7",
                "[2001:db8::7]",
                "2001:db8::/32",
                "2001:db8:0:0::7/128",
                "::/0",
                "*",
            ],
            &[
                "2001:db8::8",
                "2001:db9::/32",
                "2001:db8::/129",
                "0.0.0.0/0",
                "db8::7",
            ],
        ),
        (
            "127.0.0.1",
            &["127.0.0.0/8", "127.0.0.1"],
            &["localhost", "0.0.1"],
        ),
        ("relay.lab.example.", &["lab.example"], &["other.example"]),
    ];

    #[test]
    fn session_from_what_it_is_handed_decision_8_a_member_goes_past_the_proxy_only_when_either_list_names_every_one_of_its_relays()
     {
        for case in 0..PROPERTY_CASES {
            let mut draws = Draws::seeded(case);
            let (host, naming, near) = draws.pick(&NAMED_AND_NOT);
            let is_named = draws.pick(&[true, false]);
            let entries = if is_named { naming } else { near };
            let entry = entries[draws.usize_through(entries.len().saturating_sub(1))];
            let list = draws.pick(&["{}", "other.test,{}", "{} other.test", " , {} ,"]);
            let variable = draws.pick(&EXEMPT_HOSTS_VARIABLES);
            let second_relay = draws.pick(&[None, Some("elsewhere.test"), Some("other.test")]);
            let way = way_named_by(&[
                (Variable::HttpsProxy, "http://proxy.example:3128".into()),
                (variable, list.replace("{}", entry).into()),
            ])
            .unwrap();
            let relays: Vec<RelayUrl> = std::iter::once(host)
                .chain(second_relay)
                .map(relay_at)
                .collect();
            let second_is_named = entry == "*"
                || second_relay
                    .is_none_or(|second| second == "other.test" && list.contains("other.test"));

            let goes_through = way.web_proxy_to(&relays).is_some();

            assert_eq!(
                goes_through,
                !(is_named && second_is_named),
                "case {case}: {relays:?} with {variable}={}",
                list.replace("{}", entry)
            );
        }
    }

    #[test]
    fn session_from_what_it_is_handed_decision_8_a_node_that_knows_no_relay_yet_goes_through_the_proxy_whatever_is_exempt()
     {
        let way = way_named_by(&[
            (Variable::HttpsProxy, "http://proxy.example:3128".into()),
            (Variable::NoProxy, "*".into()),
        ])
        .unwrap();

        assert!(way.web_proxy_to(&[]).is_some());
    }

    #[test]
    fn session_from_what_it_is_handed_decision_9_the_systems_authorities_are_trusted_beside_those_compiled_in()
     {
        const COMPILED_IN: &str = "mode: EmbeddedWebPki";
        let mut system_authorities = CertificateResult::default();
        system_authorities.certs.push(b"planted".to_vec().into());

        let way = WayToRelays::named_by(environment(&[]), system_authorities).unwrap();

        let trusted = format!("{:?}", way.authorities());
        let without = format!("{:?}", WayToRelays::default().authorities());
        assert!(trusted.contains(COMPILED_IN), "{trusted}");
        assert!(without.contains(COMPILED_IN), "{without}");
        assert_ne!(trusted, without);
    }
}
