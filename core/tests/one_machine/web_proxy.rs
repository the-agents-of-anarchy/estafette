use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use data_encoding::BASE64;
use iroh_relay::tls::default_provider;
use rustls::pki_types::PrivatePkcs8KeyDer;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

use crate::driven_runtime::DrivenRuntime;

/// The user name the proxy asks for.
const PROXY_USER: &str = "session";
/// The password the proxy asks for, which nothing the program writes may show.
pub const PROXY_PASSWORD: &str = "planted-proxy-password";
/// The start of the header line a client gives its user name and password in.
const AUTHORIZATION_HEADER: &str = "proxy-authorization: Basic ";
/// The method of a request for a tunnel.
const TUNNEL_METHOD: &str = "CONNECT ";
/// The answer to a request for a tunnel the proxy opens.
const TUNNEL_OPENED: &str = "HTTP/1.1 200 OK\r\n\r\n";
/// The answer to a request that gives no password, or another.
const PASSWORD_WANTED: &str =
    "HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n";
/// The answer to every request while the proxy opens no tunnel.
const NO_TUNNEL_OPENED: &str = "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n";
/// The longest request head the proxy reads.
const LONGEST_REQUEST_HEAD: u64 = 16_384;

/// The certificate of an authority of the proxy's own for one name, in the form a file of authorities holds.
pub struct ProxyAuthority {
    pub pem: String,
    acceptor: TlsAcceptor,
}

/// A web proxy on this machine that opens the TLS of every tunnel with its own authority's certificate and passes what it reads to one server, whatever server the tunnel is asked to.
pub struct WebProxy {
    address: SocketAddr,
    tunnels: Arc<Mutex<Vec<String>>>,
    opens_tunnels: Arc<AtomicBool>,
    _runtime: DrivenRuntime,
}

impl ProxyAuthority {
    /// An authority made for this test, whose certificate is for the name.
    pub fn certifying(name: &str) -> Self {
        let issued = rcgen::generate_simple_self_signed(vec![name.to_owned()]).unwrap();
        let certificate = issued.cert.der().clone();
        let pem = format!(
            "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
            BASE64.encode(&certificate)
        );
        let key = PrivatePkcs8KeyDer::from(issued.signing_key.serialize_der());
        let server = rustls::ServerConfig::builder_with_provider(default_provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate], key.into())
            .unwrap();
        Self {
            pem,
            acceptor: TlsAcceptor::from(Arc::new(server)),
        }
    }
}

impl WebProxy {
    /// Starts the proxy before the plain HTTP server, opening TLS as the authority.
    pub fn started_before(server: SocketAddr, authority: &ProxyAuthority) -> Self {
        let runtime = DrivenRuntime::start();
        let listener = runtime
            .handle()
            .block_on(TcpListener::bind((Ipv4Addr::LOCALHOST, 0)))
            .unwrap();
        let address = listener.local_addr().unwrap();
        let tunnels = Arc::new(Mutex::new(Vec::new()));
        let tunnels_noted = Arc::clone(&tunnels);
        let opens_tunnels = Arc::new(AtomicBool::new(true));
        let opens_tunnels_now = Arc::clone(&opens_tunnels);
        let acceptor = authority.acceptor.clone();
        runtime.handle().spawn(async move {
            while let Ok((mut client, _from)) = listener.accept().await {
                if !opens_tunnels_now.load(Ordering::SeqCst) {
                    drop(client.write_all(NO_TUNNEL_OPENED.as_bytes()).await);
                    continue;
                }
                tokio::spawn(serve(
                    client,
                    server,
                    acceptor.clone(),
                    Arc::clone(&tunnels_noted),
                ));
            }
        });
        Self {
            address,
            tunnels,
            opens_tunnels,
            _runtime: runtime,
        }
    }

    /// Has the proxy open tunnels from now on, or none, each one open staying open.
    pub fn open_tunnels(&self, opens: bool) {
        self.opens_tunnels.store(opens, Ordering::SeqCst);
    }

    /// The proxy's address as an environment names it, its user name and password in it.
    pub fn url_with_password(&self) -> String {
        format!("http://{}", self.address_with_password())
    }

    /// The proxy's address with its user name and password in it and no scheme.
    pub fn address_with_password(&self) -> String {
        format!("{PROXY_USER}:{PROXY_PASSWORD}@{}", self.address)
    }

    /// The proxy's address as an environment names it, with no user name and no password.
    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    /// The server each tunnel opened so far was asked to, by host and port, in order.
    pub fn tunnels(&self) -> Vec<String> {
        self.tunnels.lock().unwrap().clone()
    }
}

/// A web server on this machine that holds a certificate and passes what it reads to one plain HTTP server, as the reverse proxy of a host does.
pub struct TlsFront {
    pub port: u16,
    _runtime: DrivenRuntime,
}

impl TlsFront {
    /// Starts the front before the plain HTTP server, under the authority's certificate.
    pub fn started_before(server: SocketAddr, authority: &ProxyAuthority) -> Self {
        let runtime = DrivenRuntime::start();
        let listener = runtime
            .handle()
            .block_on(TcpListener::bind((Ipv4Addr::LOCALHOST, 0)))
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let acceptor = authority.acceptor.clone();
        runtime.handle().spawn(async move {
            while let Ok((client, _from)) = listener.accept().await {
                tokio::spawn(pass_opened(
                    BufReader::new(client),
                    server,
                    acceptor.clone(),
                ));
            }
        });
        Self {
            port,
            _runtime: runtime,
        }
    }
}

/// Opens the client's TLS and passes every byte between the client and the server until either ends.
async fn pass_opened(
    client: BufReader<TcpStream>,
    server: SocketAddr,
    acceptor: TlsAcceptor,
) -> std::io::Result<()> {
    let mut opened = acceptor.accept(client).await?;
    let mut passed_to = TcpStream::connect(server).await?;
    tokio::io::copy_bidirectional(&mut opened, &mut passed_to).await?;
    Ok(())
}

/// Reads one request, opens the tunnel it asks for when it gives the password, and passes every byte between the client and the server until either ends.
async fn serve(
    client: TcpStream,
    server: SocketAddr,
    acceptor: TlsAcceptor,
    tunnels: Arc<Mutex<Vec<String>>>,
) -> std::io::Result<()> {
    let mut client = BufReader::new(client);
    let mut head = Vec::new();
    loop {
        let mut line = String::new();
        (&mut client)
            .take(LONGEST_REQUEST_HEAD)
            .read_line(&mut line)
            .await?;
        if line.trim_end().is_empty() {
            break;
        }
        head.push(line.trim_end().to_owned());
    }
    if !gives_the_password(&head) {
        return client.write_all(PASSWORD_WANTED.as_bytes()).await;
    }
    if let Some(target) = head
        .first()
        .and_then(|request| request.strip_prefix(TUNNEL_METHOD))
        .and_then(|request| request.split(' ').next())
    {
        tunnels.lock().unwrap().push(target.to_owned());
        client.write_all(TUNNEL_OPENED.as_bytes()).await?;
        pass_opened(client, server, acceptor).await?;
    }
    Ok(())
}

/// The user name and the password in the form a request's header holds them.
pub fn password_as_sent() -> String {
    BASE64.encode(format!("{PROXY_USER}:{PROXY_PASSWORD}").as_bytes())
}

/// Whether a header line gives the user name and the password.
fn gives_the_password(head: &[String]) -> bool {
    let wanted = password_as_sent();
    head.iter().any(|line| {
        line.get(..AUTHORIZATION_HEADER.len())
            .is_some_and(|name| name.eq_ignore_ascii_case(AUTHORIZATION_HEADER))
            && line.ends_with(&wanted)
    })
}
