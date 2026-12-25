//! What answers at a relay's URL, the one question a member asks before a rebind and while it holds one back, and the doctor asks of every relay: a connection made as a member makes it, over HTTPS with the roots members trust.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;

use iroh::dns::DnsResolver;
use iroh::{RelayUrl, SecretKey};
use iroh_relay::client::ConnectError;
use iroh_relay::tls::{CaTlsConfig, default_provider};

use super::way_to_relays::{WebProxy, relay_client};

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
