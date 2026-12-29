//! What answers at a relay's URL, the one question a member asks of every relay before a rebind and while it holds one back, and of a relay that is down until it answers, a host asks of its own relay, and the doctor asks of every relay: a connection made as a member makes it, over HTTPS with the roots members trust.

use std::fmt;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use estafette_trace::Variable;
use iroh::dns::DnsResolver;
use iroh::{RelayUrl, SecretKey};
use iroh_relay::client::ConnectError;
use iroh_relay::tls::{CaTlsConfig, default_provider};
use rustls::CertificateError;

use super::way_to_relays::{WebProxy, relay_client};
use crate::clock::{MonotonicTime, before_deadline, later_by};

/// How long a relay may take to answer when a person is to be told what answers there.
const RELAY_ANSWER_DEADLINE: Duration = Duration::from_secs(5);

/// What answered a connection to a relay, each failure with its cause.
#[derive(Debug)]
pub enum RelayAnswer {
    Relay,
    Silent(String),
    CertificateRefused {
        fault: CertificateFault,
        cause: String,
    },
    HandshakeRefused(String),
    NotARelay(String),
}

/// Why a relay that was asked did not answer as one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayFailure {
    TimedOut,
    Silent,
    CertificateRefused,
    HandshakeRefused,
    NotARelay,
}

impl RelayFailure {
    /// Why the relay did not answer as one, none when it did, from what answered in time.
    pub(crate) const fn of(answer: Option<&RelayAnswer>) -> Option<Self> {
        match answer {
            None => Some(Self::TimedOut),
            Some(RelayAnswer::Relay) => None,
            Some(RelayAnswer::Silent(_)) => Some(Self::Silent),
            Some(RelayAnswer::CertificateRefused { .. }) => Some(Self::CertificateRefused),
            Some(RelayAnswer::HandshakeRefused(_)) => Some(Self::HandshakeRefused),
            Some(RelayAnswer::NotARelay(_)) => Some(Self::NotARelay),
        }
    }
}

/// Why the certificate presented on the way to a relay is refused, printed as what the certificate is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertificateFault {
    AnotherName,
    AuthorityNotTrusted,
    OutOfItsTime(CertificateTime),
    Other,
}

/// How a certificate that is out of its time stands to this machine's clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertificateTime {
    Over,
    NotBegun,
}

impl CertificateFault {
    /// The fault that the TLS library's typed refusal of a certificate is.
    const fn of(refusal: &CertificateError) -> Self {
        match refusal {
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
                Self::AnotherName
            }
            CertificateError::UnknownIssuer => Self::AuthorityNotTrusted,
            CertificateError::Expired | CertificateError::ExpiredContext { .. } => {
                Self::OutOfItsTime(CertificateTime::Over)
            }
            CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => {
                Self::OutOfItsTime(CertificateTime::NotBegun)
            }
            _ => Self::Other,
        }
    }
}

impl fmt::Display for CertificateFault {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AnotherName => formatter.write_str("that is not valid for its name"),
            Self::AuthorityNotTrusted => write!(
                formatter,
                "signed by an authority that estafette does not trust; a web proxy that opens TLS signs with an authority of its own, which estafette trusts once {} names a PEM file that holds it",
                Variable::CertificateAuthoritiesFile
            ),
            Self::OutOfItsTime(time) => {
                write!(
                    formatter,
                    "whose time {time}; this machine's clock may be wrong"
                )
            }
            Self::Other => formatter.write_str("that is refused"),
        }
    }
}

impl fmt::Display for CertificateTime {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Over => "is over",
            Self::NotBegun => "has not begun",
        })
    }
}

/// Says what answers at a relay URL, reached through the web proxy when one is given, the side effect of asking a relay.
pub type RelayCheck = Arc<
    dyn Fn(RelayUrl, Option<&WebProxy>) -> Pin<Box<dyn Future<Output = RelayAnswer> + Send>>
        + Send
        + Sync,
>;

/// The check that connects to a relay as a member does, trusting the roots, each connection under a key and through a resolver of its own.
///
/// # Errors
///
/// Fails when TLS cannot be set up with the roots.
pub fn relay_check_as_a_member(
    roots: &CaTlsConfig,
    fresh_resolver: impl Fn() -> DnsResolver + Send + Sync + 'static,
    fresh_key: impl Fn() -> SecretKey + Send + Sync + 'static,
) -> io::Result<RelayCheck> {
    let trust = roots.client_config(default_provider())?;
    Ok(Arc::new(move |relay, web_proxy| {
        let connection = relay_client(
            relay,
            fresh_key(),
            fresh_resolver(),
            trust.clone(),
            web_proxy,
        );
        Box::pin(async move {
            connection
                .connect()
                .await
                .map_or_else(answer_of_failure, |_connected| RelayAnswer::Relay)
        })
    }))
}

/// What answers at the relay asked now, none when nothing does before the relay answer deadline.
pub(crate) async fn answer_in_time(
    check_relay: &RelayCheck,
    relay: RelayUrl,
    web_proxy: Option<&WebProxy>,
    clock: &dyn MonotonicTime,
) -> Option<RelayAnswer> {
    let deadline = later_by(clock.now(), RELAY_ANSWER_DEADLINE);
    before_deadline(clock, Some(deadline), check_relay(relay, web_proxy)).await
}

/// The reason the relay fails the check, none for one that answered as a relay.
pub(crate) fn relay_failure(relay: &RelayUrl, answer: Option<&RelayAnswer>) -> Option<String> {
    match answer {
        Some(RelayAnswer::Relay) => None,
        None => Some(format!(
            "{relay} does not answer within {RELAY_ANSWER_DEADLINE:?}"
        )),
        Some(RelayAnswer::Silent(cause)) => Some(format!("{relay} does not answer: {cause}")),
        Some(RelayAnswer::CertificateRefused { fault, cause }) => {
            Some(format!("{relay} presents a certificate {fault}: {cause}"))
        }
        Some(RelayAnswer::HandshakeRefused(cause)) => Some(format!(
            "{relay} refuses the TLS handshake, so it likely holds no certificate for its name: {cause}"
        )),
        Some(RelayAnswer::NotARelay(cause)) => {
            Some(format!("{relay} answers, but not as a relay: {cause}"))
        }
    }
}

/// Tells apart a port that does not answer, a refused certificate, and an answer that is no relay's.
fn answer_of_failure(failure: ConnectError) -> RelayAnswer {
    match failure {
        ConnectError::Dial { source, .. } => RelayAnswer::Silent(source.to_string()),
        ConnectError::Tls { source, .. } => answer_of_failed_handshake(&source),
        other => RelayAnswer::NotARelay(other.to_string()),
    }
}

/// Tells apart a refused certificate, a server that refuses the handshake by an alert, and any other handshake failure.
fn answer_of_failed_handshake(failure: &io::Error) -> RelayAnswer {
    match failure
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<rustls::Error>())
    {
        Some(rustls::Error::InvalidCertificate(refusal)) => RelayAnswer::CertificateRefused {
            fault: CertificateFault::of(refusal),
            cause: failure.to_string(),
        },
        Some(rustls::Error::AlertReceived(_)) => RelayAnswer::HandshakeRefused(failure.to_string()),
        _ => RelayAnswer::NotARelay(format!("the TLS handshake failed: {failure}")),
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddr};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use rcgen::{CertificateParams, ExtendedKeyUsagePurpose};
    use tokio::net::TcpSocket;

    use super::*;
    use crate::test_relays::{LOOPBACK_NAME, https_url_at, self_signed, web_server_presenting};
    use crate::test_waits::{OrFailTheTest, answered_within};

    const TIMES_ASKED: usize = 3;
    /// How long a port with nothing listening may take to refuse a connection: chosen, not measured.
    const REFUSED_WITHIN: Duration = Duration::from_secs(10);

    /// The name a certificate is for that the test's server cannot be reached by.
    const ANOTHER_NAME: &str = "another.estafette.invalid";
    /// How long a server of the test may take to have its certificate refused: chosen, not measured.
    const CERTIFICATE_REFUSED_WITHIN: Duration = Duration::from_secs(10);

    /// The source of the made, counting each one it makes.
    fn counting<Made>(
        make: impl Fn() -> Made + Send + Sync + 'static,
    ) -> (Arc<AtomicUsize>, impl Fn() -> Made + Send + Sync + 'static) {
        let count = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&count);
        (count, move || {
            counted.fetch_add(1, Ordering::SeqCst);
            make()
        })
    }

    /// A server on this machine with a certificate that is valid for it but for the change, and why it fails the check of a member that trusts that certificate.
    async fn failure_of_a_certificate_with(
        change: impl FnOnce(&mut CertificateParams),
    ) -> (RelayUrl, String) {
        let mut parameters = CertificateParams::new(vec![LOOPBACK_NAME.to_owned()]).unwrap();
        change(&mut parameters);
        let (certificate, server) = self_signed(&parameters);
        let relay = web_server_presenting(server, "").await;
        let ask = relay_check_as_a_member(
            &CaTlsConfig::custom_roots([certificate]),
            DnsResolver::new,
            SecretKey::generate,
        )
        .unwrap();
        let answer = answered_within(
            CERTIFICATE_REFUSED_WITHIN,
            "refusal of the certificate",
            ask(relay.clone(), None),
        )
        .await
        .or_fail_the_test();
        let failure = relay_failure(&relay, Some(&answer)).unwrap();
        (relay, failure)
    }

    #[tokio::test]
    async fn told_after_an_update_decision_14_a_certificate_for_another_name_is_told_as_not_valid_for_the_relays()
     {
        let (relay, failure) = failure_of_a_certificate_with(|certificate| {
            certificate.subject_alt_names = CertificateParams::new(vec![ANOTHER_NAME.to_owned()])
                .unwrap()
                .subject_alt_names;
        })
        .await;

        assert!(
            failure.starts_with(&format!(
                "{relay} presents a certificate that is not valid for its name: invalid peer certificate: certificate not valid for name "
            )),
            "{failure}"
        );
    }

    #[tokio::test]
    async fn told_after_an_update_decision_14_a_certificate_whose_time_is_over_is_told_with_the_clock()
     {
        let (relay, failure) = failure_of_a_certificate_with(|certificate| {
            certificate.not_after = rcgen::date_time_ymd(2020, 1, 1);
        })
        .await;

        assert!(
            failure.starts_with(&format!(
                "{relay} presents a certificate whose time is over; this machine's clock may be wrong: invalid peer certificate: certificate expired: "
            )),
            "{failure}"
        );
    }

    #[tokio::test]
    async fn told_after_an_update_decision_14_a_certificate_whose_time_has_not_begun_is_told_with_the_clock()
     {
        let (relay, failure) = failure_of_a_certificate_with(|certificate| {
            certificate.not_before = rcgen::date_time_ymd(3000, 1, 1);
        })
        .await;

        assert!(
            failure.starts_with(&format!(
                "{relay} presents a certificate whose time has not begun; this machine's clock may be wrong: invalid peer certificate: certificate not valid yet: "
            )),
            "{failure}"
        );
    }

    #[tokio::test]
    async fn told_after_an_update_decision_14_any_other_fault_of_a_certificate_is_told_in_the_library_s_words()
     {
        let (relay, failure) = failure_of_a_certificate_with(|certificate| {
            certificate.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        })
        .await;

        assert_eq!(
            failure,
            format!(
                "{relay} presents a certificate that is refused: invalid peer certificate: certificate does not allow extended key usage for server authentication, allows client authentication"
            )
        );
    }

    #[tokio::test]
    async fn members_without_a_host_7_each_question_goes_under_a_key_of_its_own_and_through_the_name_servers_the_machine_has_then()
     {
        let port_held_closed = TcpSocket::new_v4().unwrap();
        port_held_closed
            .bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .unwrap();
        let relay = https_url_at(port_held_closed.local_addr().unwrap());
        let (resolvers_made, fresh_resolver) = counting(DnsResolver::new);
        let (keys_made, fresh_key) = counting(SecretKey::generate);
        let ask =
            relay_check_as_a_member(&CaTlsConfig::embedded(), fresh_resolver, fresh_key).unwrap();

        for _ in 0..TIMES_ASKED {
            let answer = answered_within(REFUSED_WITHIN, "refusal", ask(relay.clone(), None))
                .await
                .or_fail_the_test();
            assert!(RelayFailure::of(Some(&answer)).is_some(), "{answer:?}");
        }

        assert_eq!(resolvers_made.load(Ordering::SeqCst), TIMES_ASKED);
        assert_eq!(keys_made.load(Ordering::SeqCst), TIMES_ASKED);
        drop(port_held_closed);
    }
}
