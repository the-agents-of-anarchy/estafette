//! What answers at a relay's URL, the one question a member asks before a rebind and while it holds one back, and the doctor asks of every relay: a connection made as a member makes it, over HTTPS with the roots members trust.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use iroh::dns::DnsResolver;
use iroh::{RelayUrl, SecretKey};
use iroh_relay::client::ConnectError;
use iroh_relay::tls::{CaTlsConfig, default_provider};

use super::way_to_relays::{WebProxy, relay_client};
use crate::clock::{MonotonicTime, before_deadline, later_by};

/// How long a relay may take to answer when a person is to be told what answers there.
const RELAY_ANSWER_DEADLINE: Duration = Duration::from_secs(5);

/// What answered a connection to a relay, each failure with its cause.
#[derive(Debug)]
pub enum RelayAnswer {
    Relay,
    Silent(String),
    CertificateRefused(String),
    HandshakeRefused(String),
    NotARelay(String),
}

impl RelayAnswer {
    /// Whether it is a relay that answered.
    #[must_use]
    pub(crate) const fn comes_from_a_relay(&self) -> bool {
        match self {
            Self::Relay => true,
            Self::Silent(_)
            | Self::CertificateRefused(_)
            | Self::HandshakeRefused(_)
            | Self::NotARelay(_) => false,
        }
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
        Some(RelayAnswer::CertificateRefused(cause)) => Some(format!(
            "{relay} presents a certificate that is not valid for its name: {cause}"
        )),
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
        Some(rustls::Error::InvalidCertificate(_)) => {
            RelayAnswer::CertificateRefused(failure.to_string())
        }
        Some(rustls::Error::AlertReceived(_)) => RelayAnswer::HandshakeRefused(failure.to_string()),
        _ => RelayAnswer::NotARelay(format!("the TLS handshake failed: {failure}")),
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddr};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::net::TcpSocket;

    use super::*;
    use crate::test_relays::https_url_at;
    use crate::test_waits::{OrFailTheTest, answered_within};

    const TIMES_ASKED: usize = 3;
    /// How long a port with nothing listening may take to refuse a connection: chosen, not measured.
    const REFUSED_WITHIN: Duration = Duration::from_secs(10);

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
            assert!(!answer.comes_from_a_relay(), "{answer:?}");
        }

        assert_eq!(resolvers_made.load(Ordering::SeqCst), TIMES_ASKED);
        assert_eq!(keys_made.load(Ordering::SeqCst), TIMES_ASKED);
        drop(port_held_closed);
    }
}
