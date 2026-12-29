//! What a test has answer a member or the doctor that asks a relay: an answer the test makes up, or a relay on this machine and the certificate it presents.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use iroh::RelayUrl;
use iroh_relay::tls::default_provider;
use rcgen::{CertificateParams, KeyPair};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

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

/// The most bytes of a request a test's web server reads.
const REQUEST_READ_BYTES: usize = 4096;

/// The address the test's relays listen on, and the name a certificate valid for them carries.
pub const LOOPBACK_NAME: &str = "127.0.0.1";

/// A self-signed certificate for the name, with the TLS server configuration that presents it.
pub fn certificate_for(name: &str) -> (CertificateDer<'static>, rustls::ServerConfig) {
    self_signed(&CertificateParams::new(vec![name.to_owned()]).unwrap())
}

/// A self-signed certificate of the parameters, with the TLS server configuration that presents it.
pub fn self_signed(
    parameters: &CertificateParams,
) -> (CertificateDer<'static>, rustls::ServerConfig) {
    let signing_key = KeyPair::generate().unwrap();
    let certificate = parameters.self_signed(&signing_key).unwrap().der().clone();
    let key = PrivatePkcs8KeyDer::from(signing_key.serialize_der());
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

/// An HTTPS web server on this machine that gives every request the answer, holding a certificate for the name.
pub async fn web_server_certified_for(
    name: &str,
    answer: &'static str,
) -> (RelayUrl, CertificateDer<'static>) {
    let (certificate, server) = certificate_for(name);
    (web_server_presenting(server, answer).await, certificate)
}

/// An HTTPS web server on this machine that gives every request the answer, presenting what the TLS server configuration holds.
pub async fn web_server_presenting(server: rustls::ServerConfig, answer: &'static str) -> RelayUrl {
    let listener = TcpListener::bind((LOOPBACK_NAME, 0)).await.unwrap();
    let url = https_url_at(listener.local_addr().unwrap());
    let acceptor = TlsAcceptor::from(Arc::new(server));
    tokio::spawn(async move {
        while let Ok((stream, _from)) = listener.accept().await {
            if let Ok(mut secured) = acceptor.accept(stream).await {
                let mut request = [0; REQUEST_READ_BYTES];
                assert_ne!(secured.read(&mut request).await.unwrap(), 0);
                secured.write_all(answer.as_bytes()).await.unwrap();
                secured.shutdown().await.unwrap();
            }
        }
    });
    url
}

#[cfg(feature = "relay")]
pub use served::{RelayBehindAPort, RelayWithAGuestBook, https_relay};

#[cfg(feature = "relay")]
mod served {
    use std::net::Ipv4Addr;
    use std::time::Duration;

    use iroh::EndpointId;
    use iroh_relay::server::{
        Access, AccessControl, AllowAll, CertConfig, ClientRequest, ConnectionId, RelayConfig,
        Server, ServerConfig, TlsConfig,
    };
    use rustls_native_certs::CertificateResult;
    use tokio::net::TcpStream;
    use tokio::sync::watch;

    use super::{
        Arc, CertificateDer, LOOPBACK_NAME, RelayUrl, SocketAddr, TcpListener, certificate_for,
        https_url_at,
    };
    use crate::net::way_to_relays::{WayOut, WayToRelays};
    use crate::test_waits::{OrFailTheTest, answered_within};

    /// The longest a test waits for its relay to start, or for a connection to reach its port.
    const REACHED_WITHIN: Duration = Duration::from_secs(10);

    /// A relay on this machine that answers over HTTPS, asking the access control of each client, and the certificate it presents.
    pub async fn https_relay(access: impl AccessControl) -> (Server, CertificateDer<'static>) {
        let (certificate, server_config) = certificate_for(LOOPBACK_NAME);
        let mut relay = RelayConfig::new((Ipv4Addr::LOCALHOST, 0));
        relay.tls = Some(TlsConfig::new(
            (Ipv4Addr::LOCALHOST, 0),
            CertConfig::Manual { server_config },
        ));
        relay.access = Arc::new(access);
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

    /// What becomes of a connection to the port before a relay.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum AtThePort {
        LeftWaiting,
        PassedOn,
        Closed,
    }

    /// The way out of a node that is bound with the relay and trusts its certificate.
    fn way_out_to(relay: &RelayUrl, certificate: &CertificateDer<'static>) -> WayOut {
        let mut authorities = CertificateResult::default();
        authorities.certs.push(certificate.clone());
        WayOut {
            relays: vec![relay.clone()],
            way_to_relays: Arc::new(WayToRelays::named_by(|_variable| None, authorities).unwrap()),
        }
    }

    /// A relay on this machine behind a port that takes every connection and does with it what the test says: leaves it waiting at first.
    pub struct RelayBehindAPort {
        url: RelayUrl,
        certificate: CertificateDer<'static>,
        at_the_port: Arc<watch::Sender<AtThePort>>,
        connections_taken: Arc<watch::Sender<usize>>,
        _server: Server,
    }

    impl RelayBehindAPort {
        /// A relay whose port opens and whose TLS handshake never ends.
        pub async fn stalled() -> Self {
            let (server, certificate) = https_relay(AllowAll).await;
            let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let url = https_url_at(port.local_addr().unwrap());
            let at_the_port = Arc::new(watch::Sender::new(AtThePort::LeftWaiting));
            let connections_taken = Arc::new(watch::Sender::new(0));
            tokio::spawn(take_connections(
                port,
                server.https_addr().unwrap(),
                Arc::clone(&at_the_port),
                Arc::clone(&connections_taken),
            ));
            Self {
                url,
                certificate,
                at_the_port,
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

        /// Has the relay answer every connection that comes from now on, and those it left waiting.
        pub fn answer(&self) {
            self.at_the_port.send_replace(AtThePort::PassedOn);
        }

        /// Cuts every connection the relay has and closes each that comes from now on.
        pub fn go_away(&self) {
            self.at_the_port.send_replace(AtThePort::Closed);
        }

        /// The way out of a node that is bound with the relay and trusts its certificate.
        pub fn way_out(&self) -> WayOut {
            way_out_to(&self.url, &self.certificate)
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

    /// Takes every connection to the port and does with it what the test says at the time.
    async fn take_connections(
        port: TcpListener,
        relay: SocketAddr,
        at_the_port: Arc<watch::Sender<AtThePort>>,
        taken: Arc<watch::Sender<usize>>,
    ) {
        while let Ok((client, _from)) = port.accept().await {
            let becomes = *at_the_port.borrow();
            match becomes {
                AtThePort::LeftWaiting => {
                    drop(tokio::spawn(leave_waiting(
                        client,
                        relay,
                        at_the_port.subscribe(),
                    )));
                }
                AtThePort::PassedOn => {
                    drop(tokio::spawn(pass_on(
                        client,
                        relay,
                        at_the_port.subscribe(),
                    )));
                }
                AtThePort::Closed => drop(client),
            }
            taken.send_modify(|taken| *taken = taken.saturating_add(1));
        }
    }

    /// Leaves whatever the client says unheard until the relay answers, then carries the connection to it, or closes it once the relay goes away.
    async fn leave_waiting(
        client: TcpStream,
        relay: SocketAddr,
        mut at_the_port: watch::Receiver<AtThePort>,
    ) {
        let waited_for = at_the_port
            .wait_for(|becomes| *becomes != AtThePort::LeftWaiting)
            .await
            .map(|becomes| *becomes);
        if waited_for.is_ok_and(|becomes| becomes == AtThePort::PassedOn) {
            pass_on(client, relay, at_the_port).await;
        }
    }

    /// Carries the connection to the relay and back until either end closes it or the relay goes away.
    async fn pass_on(
        mut client: TcpStream,
        relay: SocketAddr,
        mut at_the_port: watch::Receiver<AtThePort>,
    ) {
        let mut served = TcpStream::connect(relay).await.unwrap();
        tokio::select! {
            _ended = tokio::io::copy_bidirectional(&mut client, &mut served) => {}
            _gone = at_the_port.wait_for(|becomes| *becomes == AtThePort::Closed) => {}
        }
    }

    /// One connection a client made to a relay, known by the id the relay gave it.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct RelayConnection {
        client: EndpointId,
        id: ConnectionId,
        ended: bool,
    }

    /// The connections made to a relay, in order, and the clients whose connections it answers, every other client's left waiting for the answer.
    #[derive(Debug, Clone)]
    struct GuestBook {
        answered: Vec<EndpointId>,
        connections: Arc<watch::Sender<Vec<RelayConnection>>>,
    }

    impl AccessControl for GuestBook {
        async fn on_connect(&self, request: &ClientRequest) -> Access {
            let client = request.endpoint_id();
            self.connections.send_modify(|connections| {
                connections.push(RelayConnection {
                    client,
                    id: request.connection_id(),
                    ended: false,
                });
            });
            if !self.answered.contains(&client) {
                std::future::pending::<()>().await;
            }
            Access::Allow
        }

        fn on_disconnect(&self, _client: EndpointId, id: ConnectionId) {
            self.connections.send_modify(|connections| {
                for connection in connections.iter_mut().filter(|made| made.id == id) {
                    connection.ended = true;
                }
            });
        }
    }

    /// A relay on this machine that notes every connection made to it and answers the given clients alone.
    pub struct RelayWithAGuestBook {
        url: RelayUrl,
        certificate: CertificateDer<'static>,
        guest_book: GuestBook,
        _server: Server,
    }

    impl RelayWithAGuestBook {
        /// A relay that answers the clients and leaves any other waiting.
        pub async fn answering(clients: impl IntoIterator<Item = EndpointId>) -> Self {
            let guest_book = GuestBook {
                answered: clients.into_iter().collect(),
                connections: Arc::new(watch::Sender::new(Vec::new())),
            };
            let (server, certificate) = https_relay(guest_book.clone()).await;
            Self {
                url: https_url_at(server.https_addr().unwrap()),
                certificate,
                guest_book,
                _server: server,
            }
        }

        /// The URL members know the relay by.
        pub fn url(&self) -> &str {
            self.url.as_str()
        }

        /// The certificate the relay presents.
        pub fn certificate(&self) -> CertificateDer<'static> {
            self.certificate.clone()
        }

        /// The way out of a member that is bound with the relay and trusts its certificate.
        pub fn way_out(&self) -> WayOut {
            way_out_to(&self.url, &self.certificate)
        }

        /// Every connection the client made, in order, once it has made one.
        pub async fn connections_of(&self, client: EndpointId) -> Vec<RelayConnection> {
            self.connections_once_any("the client", |made| made.client == client)
                .await
        }

        /// Waits until a client the relay does not answer has come to it.
        pub async fn left_a_stranger_waiting(&self) {
            self.connections_once_any("a client the relay does not answer", |made| {
                !self.guest_book.answered.contains(&made.client)
            })
            .await;
        }

        /// The connections that meet the condition, once there is one.
        async fn connections_once_any(
            &self,
            whose: &str,
            meets: impl Fn(&RelayConnection) -> bool + Sync,
        ) -> Vec<RelayConnection> {
            let mut connections = self.guest_book.connections.subscribe();
            answered_within(
                REACHED_WITHIN,
                &format!("connection of {whose} to the test's relay"),
                connections.wait_for(|made| made.iter().any(&meets)),
            )
            .await
            .or_fail_the_test()
            .expect("the relay holds the sender of its guest book")
            .iter()
            .filter(|made| meets(made))
            .copied()
            .collect()
        }
    }
}
