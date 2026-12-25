//! What a test has answer a member or the doctor that asks a relay: an answer the test makes up, or a relay on this machine and the certificate it presents.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use iroh::RelayUrl;
use iroh_relay::tls::default_provider;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};

use crate::net::relay_check::{RelayAnswer, RelayCheck};

/// Why a relay does not answer when the test says that it does not.
const SAID_SILENT: &str = "the test says that no relay answers here";

/// The question asked of relays that answer as the test says of each, whatever the way to it.
pub fn answered_by<Answering>(
    answers: impl Fn(RelayUrl) -> Answering + Send + Sync + 'static,
) -> RelayCheck
where
    Answering: Future<Output = bool> + Send + 'static,
{
    Arc::new(move |relay, _web_proxy| {
        let answering = answers(relay);
        Box::pin(async move {
            if answering.await {
                RelayAnswer::Relay
            } else {
                RelayAnswer::Silent(SAID_SILENT.to_owned())
            }
        })
    })
}

/// The question asked of relays that all answer at once.
pub fn every_relay_answers() -> RelayCheck {
    answered_by(|_relay| async { true })
}

/// The address the test's relays listen on, and the name a certificate valid for them carries.
pub const LOOPBACK_NAME: &str = "127.0.0.1";

/// A self-signed certificate for the name, with the TLS server configuration that presents it.
pub fn certificate_for(name: &str) -> (CertificateDer<'static>, rustls::ServerConfig) {
    let issued = rcgen::generate_simple_self_signed(vec![name.to_owned()]).unwrap();
    let certificate = issued.cert.der().clone();
    let key = PrivatePkcs8KeyDer::from(issued.signing_key.serialize_der());
    let server = rustls::ServerConfig::builder_with_provider(default_provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate.clone()], key.into())
        .unwrap();
    (certificate, server)
}

/// The HTTPS relay URL of a server listening at the address.
pub fn https_url_at(address: SocketAddr) -> RelayUrl {
    format!("https://{address}/").parse().unwrap()
}

#[cfg(feature = "relay")]
pub use served::{RelayBehindAPort, https_relay};

#[cfg(feature = "relay")]
mod served {
    use std::net::Ipv4Addr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use iroh_relay::server::{CertConfig, RelayConfig, Server, ServerConfig, TlsConfig};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::watch;

    use super::{
        Arc, CertificateDer, LOOPBACK_NAME, RelayUrl, SocketAddr, certificate_for, https_url_at,
    };
    use crate::test_waits::{OrFailTheTest, answered_within};

    /// The longest a test waits for its relay to start, or for a connection to reach its port.
    const REACHED_WITHIN: Duration = Duration::from_secs(10);

    /// A relay on this machine that answers over HTTPS, and the certificate it presents.
    pub async fn https_relay() -> (Server, CertificateDer<'static>) {
        let (certificate, server_config) = certificate_for(LOOPBACK_NAME);
        let mut relay = RelayConfig::new((Ipv4Addr::LOCALHOST, 0));
        relay.tls = Some(TlsConfig::new(
            (Ipv4Addr::LOCALHOST, 0),
            CertConfig::Manual { server_config },
        ));
        let mut config = ServerConfig::default();
        config.relay = Some(relay);
        let server = answered_within(
            REACHED_WITHIN,
            "start of the test's relay",
            Server::spawn(config),
        )
        .await
        .or_fail_the_test()
        .unwrap();
        (server, certificate)
    }

    /// A relay on this machine behind a port that takes every connection and answers none of them until the test has it answer.
    pub struct RelayBehindAPort {
        url: RelayUrl,
        certificate: CertificateDer<'static>,
        answers: Arc<AtomicBool>,
        connections_taken: Arc<watch::Sender<usize>>,
        _server: Server,
    }

    impl RelayBehindAPort {
        /// A relay whose port opens and whose TLS handshake never ends.
        pub async fn stalled() -> Self {
            let (server, certificate) = https_relay().await;
            let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let url = https_url_at(port.local_addr().unwrap());
            let answers = Arc::new(AtomicBool::new(false));
            let connections_taken = Arc::new(watch::Sender::new(0));
            tokio::spawn(take_connections(
                port,
                server.https_addr().unwrap(),
                Arc::clone(&answers),
                Arc::clone(&connections_taken),
            ));
            Self {
                url,
                certificate,
                answers,
                connections_taken,
                _server: server,
            }
        }

        /// The URL members know the relay by.
        pub fn url(&self) -> &str {
            self.url.as_str()
        }

        /// The certificate the relay presents once it answers.
        pub fn certificate(&self) -> CertificateDer<'static> {
            self.certificate.clone()
        }

        /// Has the relay answer every connection that comes from now on, those it left waiting waiting still.
        pub fn answer(&self) {
            self.answers.store(true, Ordering::SeqCst);
        }

        /// How many connections the port has taken.
        pub fn connections_taken(&self) -> usize {
            *self.connections_taken.borrow()
        }

        /// Waits until the port has taken more connections than it had by then.
        pub async fn reached_since(&self, taken_by_then: usize) {
            let mut connections_taken = self.connections_taken.subscribe();
            answered_within(
                REACHED_WITHIN,
                "connection to the port of the test's relay",
                connections_taken.wait_for(|taken| *taken > taken_by_then),
            )
            .await
            .or_fail_the_test()
            .expect("the relay holds the sender of its count");
        }
    }

    /// Takes every connection to the port, passing it to the relay when the relay answers and leaving it waiting when it does not.
    async fn take_connections(
        port: TcpListener,
        relay: SocketAddr,
        answers: Arc<AtomicBool>,
        taken: Arc<watch::Sender<usize>>,
    ) {
        while let Ok((client, _from)) = port.accept().await {
            if answers.load(Ordering::SeqCst) {
                tokio::spawn(pass_on(client, relay));
            } else {
                tokio::spawn(leave_waiting(client));
            }
            taken.send_modify(|taken| *taken = taken.saturating_add(1));
        }
    }

    /// Hears whatever the client says and says nothing back, until the client closes the connection.
    async fn leave_waiting(mut client: TcpStream) {
        drop(tokio::io::copy(&mut client, &mut tokio::io::sink()).await);
    }

    /// Carries the connection to the relay and back until either end closes it.
    async fn pass_on(mut client: TcpStream, relay: SocketAddr) {
        let mut served = TcpStream::connect(relay).await.unwrap();
        drop(tokio::io::copy_bidirectional(&mut client, &mut served).await);
    }
}
