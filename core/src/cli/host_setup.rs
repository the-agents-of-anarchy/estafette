#![expect(
    clippy::disallowed_methods,
    reason = "here a host's own key and certificate are placed"
)]

use std::fmt;
use std::io;
use std::net::IpAddr;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};

use clap::Subcommand;
use iroh::{PublicKey, SecretKey, Signature};

use super::debug::DebugArgs;
use super::guide::as_the_guide_shows;
use super::handed_invitation::configured_host;
use super::infra::{
    BEHIND_PROXY_SUMMARY, CERTIFYING_PLACE, DOMAIN_PLACEHOLDER, HostNetwork, HostToServe,
    InfrastructureFilesystem, NETWORK_PLACEHOLDER, RelayDomain, behind_proxy_long_help,
    parse_relay_domain, proxy_port_parser, start_from_the_hosts_files,
};
use crate::config::{NetworkConfig, host_relay_url};
use crate::crypto::{parse_host_certificate, render_host_certificate, verify_host_certificate};
use crate::dirs::{Directories, host_certificate_file_name, host_key_file_name};
use crate::handle::Handle;
use crate::invite::{InviteError, parse_with_prefix};
use crate::keys::{parse_secret_key, render_network_secret, render_public_key, render_secret_key};
use crate::program::{join_network_command, network_command};
use crate::session_start::{NetworkKeeping, SessionNetwork};
use crate::wire::HostSetup;
use estafette_private_entry::LeftBehind;
pub use estafette_trace::HOST_SETUP_VARIABLE;
use estafette_trace::SETUP_LINE_PREFIX;

/// The name the command line parses the new host's command by and its trace writes.
pub const RUN_PREPARED_HOST_COMMAND: &str = "run-prepared-host";

const RUN_PREPARED_HOST_ABOUT: &str = "Run the host that prepare-host made, from its setup line";

/// The new host's command of the operator command line.
#[derive(Debug, Clone, Subcommand)]
pub enum PreparedHostCommand {
    #[command(name = RUN_PREPARED_HOST_COMMAND, about = RUN_PREPARED_HOST_ABOUT, long_about = run_prepared_host_long_about())]
    RunPreparedHost {
        /// The IP address the embedded relay binds, as run-infrastructure takes it
        bind_address: IpAddr,
        #[arg(long, value_name = "PORT", help = BEHIND_PROXY_SUMMARY, long_help = behind_proxy_long_help(), value_parser = proxy_port_parser())]
        behind_proxy: Option<NonZeroU16>,
        #[command(flatten)]
        debug: DebugArgs,
    },
}

/// What running prepare-host again does where no file names the host it prepared.
pub const LOSS_OF_AN_UNRECORDED_LINE: &str = "the same command prints another line, and a second line for one domain makes a second host that takes the first one's members";

/// Where the setup line of a prepared host goes.
#[must_use]
pub fn place_of_a_setup_line() -> String {
    format!("where the host is to start, {}", as_the_guide_shows())
}

/// What the help says of keeping a setup line and of what a lost one costs.
#[must_use]
pub fn keeping_a_setup_line() -> String {
    format!(
        "keep a copy where you keep passwords. Once the host has run, it also starts from its own files. {}. Where the network's file names the host, a lost line cannot be made again, and without those files the host needs another domain; where prepare-host ran without that file, {LOSS_OF_AN_UNRECORDED_LINE}",
        needing_the_network_too()
    )
}

/// The long help of the run-prepared-host command.
fn run_prepared_host_long_about() -> String {
    format!(
        "Run the host that {} made, from its setup line, until interrupted.\n\nReads: the setup line in the environment variable {HOST_SETUP_VARIABLE}, which gives the network and its other hosts at every start; the host key, the host certificate and the last record counter, where they stand.\nProduces: the key and the certificate where none stand, readable by you alone, and then what run-infrastructure produces for the line's network and domain, except that the hosts it learns are saved nowhere: it holds them as long as it runs. A network configuration file here is neither read nor written.\nWhoever reads the line is the host and holds the network's secret. It was shown once, by prepare-host, and goes in {HOST_SETUP_VARIABLE} where the host runs; {}.\nRefuses: a variable that is not set, or whose line does not decode, is of another version or holds a certificate that does not verify; a standing file that holds another key or certificate than the line, writing nothing.",
        network_command("prepare-host"),
        keeping_a_setup_line()
    )
}

/// What a setup line gives the machine that is to be a host.
pub struct PreparedHost {
    network: Handle,
    domain: RelayDomain,
    network_with_the_other_hosts: NetworkConfig,
    key: SecretKey,
    certificate: Signature,
}

impl PreparedHost {
    /// Refuses a standing file of a host whose text is another host's.
    fn require_own(&self, file: HostFile, path: &Path, text: &str) -> Result<(), HostNotPlaced> {
        let is_own = match file {
            HostFile::Key => parse_secret_key(text)
                .is_ok_and(|standing| standing.to_bytes() == self.key.to_bytes()),
            HostFile::Certificate => parse_host_certificate(text) == Some(self.certificate),
        };
        if is_own {
            Ok(())
        } else {
            Err(HostNotPlaced::AnotherHostStands(AnotherHostStands {
                network: self.network.clone(),
                differing: file,
                path: path.to_owned(),
            }))
        }
    }
}

/// A field of a setup line whose value this program cannot use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupField {
    NetworkName,
    Domain,
    OwnerKey,
    OtherHosts,
}

impl fmt::Display for SetupField {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NetworkName => "network name",
            Self::Domain => "domain",
            Self::OwnerKey => "owner key",
            Self::OtherHosts => "list of other hosts",
        })
    }
}

/// Why the value of the setup line's variable makes no host, saying how to make a line that does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupLineRefused {
    NotSet,
    NotDecoded(InviteError),
    UnusableField(SetupField),
    CertificateNotVerified,
}

impl SetupLineRefused {
    /// What to do with the line that was refused, none where the reason says it.
    const fn act(&self) -> Option<&'static str> {
        match self {
            Self::NotDecoded(InviteError::CutOrDamaged | InviteError::OfAnotherVersion) => None,
            Self::NotSet
            | Self::NotDecoded(
                InviteError::WrongPrefix { .. } | InviteError::NoHost | InviteError::Encode(_),
            )
            | Self::UnusableField(_)
            | Self::CertificateNotVerified => {
                Some("Put the whole setup line in it, from where you keep it")
            }
        }
    }
}

impl fmt::Display for SetupLineRefused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotSet => write!(formatter, "{HOST_SETUP_VARIABLE} is not set")?,
            Self::NotDecoded(source) => write!(
                formatter,
                "{HOST_SETUP_VARIABLE} holds no setup line: {source}"
            )?,
            Self::UnusableField(field) => write!(
                formatter,
                "{HOST_SETUP_VARIABLE} holds a setup line whose {field} is not usable"
            )?,
            Self::CertificateNotVerified => write!(
                formatter,
                "{HOST_SETUP_VARIABLE} holds a setup line whose certificate does not verify"
            )?,
        }
        if let Some(act) = self.act() {
            write!(formatter, ". {act}")?;
        }
        write!(
            formatter,
            ". If it is lost, a host that has run starts from its own files, where it ran: {}. {}. With neither line nor files, make a line for a domain that has had no host: {}, {CERTIFYING_PLACE}",
            start_from_the_hosts_files(NETWORK_PLACEHOLDER, DOMAIN_PLACEHOLDER),
            needing_the_network_too(),
            network_command(&format!(
                "prepare-host {NETWORK_PLACEHOLDER} {DOMAIN_PLACEHOLDER}"
            ))
        )
    }
}

impl std::error::Error for SetupLineRefused {}

/// The host that the setup line handed over makes of this machine.
///
/// # Errors
///
/// Returns [`SetupLineRefused`] for no value, a value that is no setup line of this version, and a certificate the line's owner did not sign for its key.
pub fn prepared_host_in(handed: Option<&str>) -> Result<PreparedHost, SetupLineRefused> {
    let line = handed.ok_or(SetupLineRefused::NotSet)?;
    let setup: HostSetup =
        parse_with_prefix(SETUP_LINE_PREFIX, line).map_err(SetupLineRefused::NotDecoded)?;
    let network = setup
        .network
        .parse()
        .map_err(|_refusal| SetupLineRefused::UnusableField(SetupField::NetworkName))?;
    let domain = parse_relay_domain(&setup.domain)
        .map_err(|_refusal| SetupLineRefused::UnusableField(SetupField::Domain))?;
    let owner = PublicKey::from_bytes(setup.owner.as_bytes())
        .map_err(|_refusal| SetupLineRefused::UnusableField(SetupField::OwnerKey))?;
    let hosts = setup
        .hosts
        .iter()
        .map(|host| {
            configured_host(host)
                .ok()
                .filter(|host| host_relay_url(&host.relay).is_some())
        })
        .collect::<Option<_>>()
        .ok_or(SetupLineRefused::UnusableField(SetupField::OtherHosts))?;
    let key = SecretKey::from_bytes(setup.key.as_bytes());
    let certificate = Signature::from_bytes(&setup.certificate.0);
    verify_host_certificate(&owner, &key.public(), &certificate)
        .map_err(|_mismatch| SetupLineRefused::CertificateNotVerified)?;
    Ok(PreparedHost {
        network,
        domain,
        network_with_the_other_hosts: NetworkConfig {
            secret: render_network_secret(&setup.secret),
            owner: render_public_key(&owner),
            hosts,
        },
        key,
        certificate,
    })
}

/// A prepared host whose key and certificate stand at their places, as [`write_host_files`] leaves it.
pub struct HostWithItsFiles(PreparedHost);

impl HostWithItsFiles {
    /// The host to serve, on the network that its line gives.
    #[must_use]
    pub fn into_host_to_serve(
        self,
        bind_address: IpAddr,
        behind_proxy: Option<NonZeroU16>,
    ) -> HostToServe {
        HostToServe {
            network: HostNetwork {
                name: self.0.network,
                kept: SessionNetwork {
                    config: self.0.network_with_the_other_hosts,
                    keeping: NetworkKeeping::InThisProcessAlone,
                },
            },
            domain: self.0.domain,
            bind_address,
            behind_proxy,
        }
    }
}

/// Writes the host key and the certificate at their places where none stand, and returns the host that has them.
///
/// # Errors
///
/// Returns [`HostNotPlaced`] naming a standing file that holds another value than the line, in which case nothing is written, or a file that could not be read or written.
pub fn write_host_files(
    prepared: PreparedHost,
    directories: &Directories,
    filesystem: &impl InfrastructureFilesystem,
) -> Result<HostWithItsFiles, HostNotPlaced> {
    place_host_files(&prepared, directories, filesystem)?;
    Ok(HostWithItsFiles(prepared))
}

/// Judges both standing files by the line, and then writes what is missing, the key first since it decides which host this machine is.
fn place_host_files(
    prepared: &PreparedHost,
    directories: &Directories,
    filesystem: &impl InfrastructureFilesystem,
) -> Result<(), HostNotPlaced> {
    let mut missing = Vec::new();
    for file in [HostFile::Key, HostFile::Certificate] {
        let path = file.path(&prepared.network, directories);
        match standing_text(&path, filesystem)? {
            Some(text) => prepared.require_own(file, &path, &text)?,
            None => missing.push((file, path)),
        }
    }
    for (file, path) in missing {
        let contents = file.contents(prepared);
        if let Some(text) = write_unless_another_start_did(&path, &contents, filesystem)? {
            prepared.require_own(file, &path, &text)?;
        }
    }
    Ok(())
}

/// Writes a new file readable by its owner alone, in a private directory, returning the text of the one that another start wrote there first, none where this start wrote its own.
fn write_unless_another_start_did(
    path: &Path,
    contents: &str,
    filesystem: &impl InfrastructureFilesystem,
) -> Result<Option<String>, HostNotPlaced> {
    make_directory_of(path, filesystem)?;
    match filesystem.create_new_owner_only_file(path, contents) {
        Ok(()) => Ok(None),
        Err(source) if source.kind() == io::ErrorKind::AlreadyExists => {
            LeftBehind::carried_by(source).map_or_else(
                || {
                    filesystem
                        .read_text(path)
                        .map(Some)
                        .map_err(io_failure(path))
                },
                |left_behind| Err(io_failure(path)(io::Error::other(left_behind.sentence()))),
            )
        }
        Err(source) => Err(io_failure(path)(source)),
    }
}

/// Where a setup line starts whose place is taken here.
const WHERE_NOTHING_STANDS: &str = "on another server or with an empty volume";

/// Another host than the setup line's, which stands on this machine under the name of the line's network.
#[derive(Debug)]
pub struct AnotherHostStands {
    network: Handle,
    differing: HostFile,
    path: PathBuf,
}

impl fmt::Display for AnotherHostStands {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            network,
            differing,
            path,
        } = self;
        write!(
            formatter,
            "a host of network {} already stands here: {} holds another {differing} than the setup line in {HOST_SETUP_VARIABLE}, so nothing was written. Start that host as it was started before, or this line {WHERE_NOTHING_STANDS}. Or, to give that host up, end it and move {} and {} out of `{}`. Keep the key: without it that host never comes back",
            network.as_str(),
            path.display(),
            host_key_file_name(network),
            host_certificate_file_name(network),
            path.parent().unwrap_or(path).display()
        )
    }
}

/// A file of a standing host that a setup line is compared with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostFile {
    Key,
    Certificate,
}

impl fmt::Display for HostFile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Key => "host key",
            Self::Certificate => "certificate",
        })
    }
}

impl HostFile {
    /// Where the file of the network's host stands.
    fn path(self, network: &Handle, directories: &Directories) -> PathBuf {
        match self {
            Self::Key => directories.infrastructure_key_file(network),
            Self::Certificate => directories.infrastructure_certificate_file(network),
        }
    }

    /// What the file of the prepared host holds.
    fn contents(self, prepared: &PreparedHost) -> String {
        match self {
            Self::Key => render_secret_key(&prepared.key),
            Self::Certificate => {
                format!("{}\n", render_host_certificate(&prepared.certificate))
            }
        }
    }
}

/// The text of the file at the path, none where no file stands.
fn standing_text(
    path: &Path,
    filesystem: &impl InfrastructureFilesystem,
) -> Result<Option<String>, HostNotPlaced> {
    match filesystem.read_text(path) {
        Ok(text) => Ok(Some(text)),
        Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(io_failure(path)(source)),
    }
}

/// What a host that starts from its own files needs beside them, as a sentence without its period.
#[must_use]
pub fn needing_the_network_too() -> String {
    format!(
        "Those are its key and its certificate, so where the network has no file there, first join it with {}",
        join_network_command()
    )
}

/// The private directory that holds the file, made where it is missing.
fn make_directory_of(
    file: &Path,
    filesystem: &impl InfrastructureFilesystem,
) -> Result<(), HostNotPlaced> {
    file.parent().map_or(Ok(()), |parent| {
        filesystem
            .create_private_directory(parent)
            .map_err(io_failure(parent))
    })
}

/// Turns an I/O error into the failure naming the path.
fn io_failure(path: &Path) -> impl FnOnce(io::Error) -> HostNotPlaced {
    |source| HostNotPlaced::Io {
        path: path.to_owned(),
        source,
    }
}

/// Why the key and the certificate of a prepared host are not at their places, stated for whoever started it.
#[derive(Debug)]
pub enum HostNotPlaced {
    AnotherHostStands(AnotherHostStands),
    Io { path: PathBuf, source: io::Error },
}

impl fmt::Display for HostNotPlaced {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AnotherHostStands(standing) => write!(formatter, "{standing}"),
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::OnceLock;

    use super::*;
    use crate::crypto::{HostKeySeed, KEY_LEN, NetworkSecret, sign_host_certificate};
    use crate::dirs::DirectoryFilesystem;
    use crate::dirs::scratch::scratch_environment;
    use crate::invite::render_with_prefix;
    use crate::secret_leak_forms::{SECRET_DEBUG_CASES, text_forms_of};
    use crate::seeded_draws::Draws;
    use crate::wire::{HostAddr, SignatureBytes, Version, WirePublicKey, WireRelayUrl};
    use estafette_private_entry::{numbered_temporary_path, with_cleanup_outcome};

    /// A setup whose certificate the owner made for its key, naming one other host.
    fn certified_setup() -> HostSetup {
        let owner = SecretKey::from_bytes(&[1; KEY_LEN]);
        let key = SecretKey::from_bytes(&[2; KEY_LEN]);
        HostSetup {
            v: Version::CURRENT,
            network: "acme".to_owned(),
            secret: NetworkSecret::from_bytes([3; KEY_LEN]),
            owner: WirePublicKey::from(owner.public()),
            hosts: vec![HostAddr {
                v: Version::CURRENT,
                id: WirePublicKey::from(SecretKey::from_bytes(&[4; KEY_LEN]).public()),
                relay: WireRelayUrl::try_from("https://other.estafette.invalid/".to_owned())
                    .unwrap(),
            }],
            domain: "relay.estafette.invalid".to_owned(),
            key: HostKeySeed::from_bytes(key.to_bytes()),
            certificate: SignatureBytes(sign_host_certificate(&owner, &key.public()).to_bytes()),
        }
    }

    /// A disk with no file at the start, where each write of a new file ends as `write_new` says and a read finds the text that `written_meanwhile` holds by then.
    struct ContestedDisk<'a> {
        write_new: &'a (dyn Fn(&Path) -> io::Result<()> + Sync),
        written_meanwhile: &'a OnceLock<String>,
    }

    impl DirectoryFilesystem for ContestedDisk<'_> {
        fn create_private_directory(&self, _path: &Path) -> io::Result<()> {
            Ok(())
        }

        fn user_id(&self) -> u32 {
            1000
        }
    }

    impl InfrastructureFilesystem for ContestedDisk<'_> {
        fn read_text(&self, _path: &Path) -> io::Result<String> {
            self.written_meanwhile
                .get()
                .cloned()
                .ok_or_else(|| io::ErrorKind::NotFound.into())
        }

        fn create_new_owner_only_file(&self, path: &Path, _contents: &str) -> io::Result<()> {
            (self.write_new)(path)
        }

        fn replace_owner_only_file(&self, _path: &Path, _contents: &str) -> io::Result<()> {
            Err(io::ErrorKind::PermissionDenied.into())
        }

        fn require_absent_or_private_directory(&self, _path: &Path) -> io::Result<()> {
            Ok(())
        }
    }

    /// The directories every disk here is asked for.
    fn directories() -> Directories {
        Directories::establish(
            scratch_environment(Path::new("/scratch")),
            &ContestedDisk {
                write_new: &|_path| Ok(()),
                written_meanwhile: &OnceLock::new(),
            },
        )
        .unwrap()
    }

    /// How a start from the certified setup's line is refused on the disk.
    fn refusal_on(disk: &ContestedDisk<'_>) -> String {
        let line = render_with_prefix(SETUP_LINE_PREFIX, &certified_setup()).unwrap();
        let prepared = prepared_host_in(Some(&line)).ok().unwrap();
        write_host_files(prepared, &directories(), disk)
            .err()
            .unwrap()
            .to_string()
    }

    #[test]
    fn host_from_one_line_decision_6_a_start_that_leaves_a_temporary_file_beside_anothers_names_it()
    {
        let key_file = directories().infrastructure_key_file(&"acme".parse().unwrap());

        let refusal = refusal_on(&ContestedDisk {
            write_new: &|path| {
                Err(with_cleanup_outcome(
                    io::ErrorKind::AlreadyExists.into(),
                    &numbered_temporary_path(path, 0),
                    Err(io::ErrorKind::PermissionDenied.into()),
                ))
            },
            written_meanwhile: &OnceLock::new(),
        });

        assert_eq!(
            refusal,
            format!(
                "{}: {} was left behind: permission denied",
                key_file.display(),
                numbered_temporary_path(&key_file, 0).display()
            )
        );
    }

    #[test]
    fn host_from_one_line_decision_6_another_host_made_between_the_look_and_the_write_is_refused() {
        let network: Handle = "acme".parse().unwrap();
        let key_file = directories().infrastructure_key_file(&network);
        let written_meanwhile = OnceLock::new();

        let refusal = refusal_on(&ContestedDisk {
            write_new: &|_path| {
                written_meanwhile
                    .set(render_secret_key(&SecretKey::from_bytes(&[9; KEY_LEN])))
                    .unwrap();
                Err(io::ErrorKind::AlreadyExists.into())
            },
            written_meanwhile: &written_meanwhile,
        });

        assert_eq!(
            refusal,
            AnotherHostStands {
                network,
                differing: HostFile::Key,
                path: key_file,
            }
            .to_string()
        );
    }

    fn refusal_of(setup: &HostSetup) -> Option<SetupLineRefused> {
        let line = render_with_prefix(SETUP_LINE_PREFIX, setup).unwrap();
        prepared_host_in(Some(&line)).err()
    }

    #[test]
    fn host_from_one_line_decision_7_a_line_naming_an_owner_or_another_host_that_is_unusable_is_refused()
     {
        let not_a_point = WirePublicKey::from_bytes({
            let mut bytes = [0; KEY_LEN];
            bytes[0] = 2;
            bytes
        });
        let mut without_owner = certified_setup();
        without_owner.owner = not_a_point;
        let mut with_a_host_of_no_key = certified_setup();
        with_a_host_of_no_key.hosts[0].id = not_a_point;
        let mut with_a_host_over_http = certified_setup();
        with_a_host_over_http.hosts[0].relay =
            WireRelayUrl::try_from("http://other.estafette.invalid/".to_owned()).unwrap();

        assert_eq!(refusal_of(&certified_setup()), None);
        assert_eq!(
            refusal_of(&without_owner),
            Some(SetupLineRefused::UnusableField(SetupField::OwnerKey))
        );
        for setup in [with_a_host_of_no_key, with_a_host_over_http] {
            assert_eq!(
                refusal_of(&setup),
                Some(SetupLineRefused::UnusableField(SetupField::OtherHosts))
            );
        }
    }

    #[test]
    fn host_from_one_line_decision_3_the_debug_text_of_a_setup_prints_neither_the_secret_nor_the_key()
     {
        for seed in 0..SECRET_DEBUG_CASES {
            let mut draws = Draws::seeded(seed);
            let secret: [u8; KEY_LEN] = std::array::from_fn(|_| draws.byte());
            let key: [u8; KEY_LEN] = std::array::from_fn(|_| draws.byte());
            let setup = HostSetup {
                v: Version::CURRENT,
                network: "acme".to_owned(),
                secret: NetworkSecret::from_bytes(secret),
                owner: WirePublicKey::from_bytes([0; KEY_LEN]),
                hosts: Vec::new(),
                domain: "relay.estafette.invalid".to_owned(),
                key: HostKeySeed::from_bytes(key),
                certificate: SignatureBytes([0; Signature::LENGTH]),
            };

            let text = format!("{setup:?}");

            for form in [text_forms_of(&secret), text_forms_of(&key)].concat() {
                assert!(!text.contains(&form), "seed {seed}: {text}");
            }
        }
    }
}
