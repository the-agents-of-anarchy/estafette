use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use estafette::cli::cards::{
    CardCommand, CardRegistryReader, CardsDirectoryArg, RegistryArgs, run,
};
use estafette::dirs::{DirectoryFilesystem, FileTextReader, OperatingSystemFilesystem};
use estafette::event::{ExitStatus, ProcessEvent, write_run_record};
use estafette::handle::HandleError;
use estafette::sidecar::SEED_BYTES;
use estafette_trace::Variable;
use iroh::SecretKey;

mod common;

const SCRATCH_PREFIX: &str = "estafette-cli-cards";
const NETWORK: &str = "acme";
/// More bytes than `create-card` reads of a key file in search of a key.
const MORE_THAN_A_KEY_FILE_IS_READ: usize = 5000;
const KEY_AMONG_OTHER_BYTES: &str = "the card's key file holds 64 or more hexadecimal characters, but not a key's 64 alone: leave in it the 64 characters of its key and nothing else, with at most one newline after them";
const KEY_FILE_TOO_LONG: &str = "the card's key file is 4096 bytes long or longer, too long to be a key: leave in it the 64 characters of its key and nothing else, with at most one newline after them";

struct Outcome {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

fn environment_under(
    root: &Path,
    cards_dir: Option<&Path>,
) -> impl Fn(Variable) -> Option<OsString> {
    let root = root.to_owned();
    let cards_dir = cards_dir.map(|path| path.as_os_str().to_owned());
    move |variable: Variable| match variable.name() {
        "XDG_CONFIG_HOME" => Some(root.join("config").into_os_string()),
        "XDG_DATA_HOME" => Some(root.join("data").into_os_string()),
        "XDG_RUNTIME_DIR" => Some(root.join("runtime").into_os_string()),
        "ESTAFETTE_CARDS_DIR" => cards_dir.clone(),
        _ => None,
    }
}

fn run_reporting_failure(
    command: CardCommand,
    environment: impl Fn(Variable) -> Option<OsString>,
    filesystem: &(impl DirectoryFilesystem + CardRegistryReader),
    fill_seed: impl FnOnce(&mut [u8; SEED_BYTES]),
    stdout: &mut Vec<u8>,
    stderr: &mut Vec<u8>,
) -> ExitStatus {
    match run(command, environment, filesystem, fill_seed, stdout) {
        Ok(()) => ExitStatus::Success,
        Err(failure) => {
            drop(write_run_record(
                stderr,
                &ProcessEvent::CommandFailed(Box::new(failure)).into(),
            ));
            ExitStatus::Failure
        }
    }
}

fn execute(root: &Path, command: CardCommand, seed_byte: u8) -> Outcome {
    execute_with_environment(environment_under(root, None), command, seed_byte)
}

fn execute_with_environment(
    environment: impl Fn(Variable) -> Option<OsString>,
    command: CardCommand,
    seed_byte: u8,
) -> Outcome {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let filesystem = match OperatingSystemFilesystem::of_this_process() {
        Ok(filesystem) => filesystem,
        Err(failure) => {
            return Outcome {
                status: ExitStatus::Failure,
                stdout: String::new(),
                stderr: failure.to_string(),
            };
        }
    };
    let status = run_reporting_failure(
        command,
        environment,
        &filesystem,
        |seed| seed.fill(seed_byte),
        &mut stdout,
        &mut stderr,
    );
    Outcome {
        status,
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    }
}

fn registry(cards_dir: Option<PathBuf>) -> Result<RegistryArgs, HandleError> {
    Ok(RegistryArgs {
        network: NETWORK.parse()?,
        cards_directory: CardsDirectoryArg { cards_dir },
    })
}

fn create_card(
    card: &str,
    handle: &str,
    cards_dir: Option<PathBuf>,
) -> Result<CardCommand, HandleError> {
    Ok(CardCommand::CreateCard {
        registry: registry(cards_dir)?,
        card: card.parse()?,
        handle: handle.parse()?,
    })
}

fn list_cards(cards_dir: Option<PathBuf>) -> Result<CardCommand, HandleError> {
    Ok(CardCommand::ListCards {
        registry: registry(cards_dir)?,
    })
}

fn public_key_of(seed_byte: u8) -> String {
    data_encoding::HEXLOWER.encode(SecretKey::from_bytes(&[seed_byte; 32]).public().as_bytes())
}

struct CannedRegistry {
    card_file: PathBuf,
    card_text: String,
}

impl DirectoryFilesystem for CannedRegistry {
    fn create_private_directory(&self, _path: &Path) -> io::Result<()> {
        Ok(())
    }

    fn user_id(&self) -> u32 {
        0
    }

    fn whole_path(&self, path: &Path) -> io::Result<PathBuf> {
        Ok(path.to_path_buf())
    }
}

impl FileTextReader for CannedRegistry {
    fn read_text(&self, path: &Path) -> io::Result<String> {
        if path == self.card_file {
            Ok(self.card_text.clone())
        } else {
            Err(io::ErrorKind::NotFound.into())
        }
    }

    fn path_exists(&self, path: &Path) -> io::Result<bool> {
        Ok(path == self.card_file)
    }
}

impl CardRegistryReader for CannedRegistry {
    fn read_directory(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        if Some(path) == self.card_file.parent() {
            Ok(vec![self.card_file.clone()])
        } else {
            Err(io::ErrorKind::NotFound.into())
        }
    }
}

#[test]
fn list_cards_lists_the_cards_the_file_system_holds_of_spec_3_13() {
    let cards_dir = PathBuf::from("/nowhere-on-disk/cards");
    let registry = CannedRegistry {
        card_file: cards_dir.join(NETWORK).join("ana.yaml"),
        card_text: format!("handle: ana\npublic_key: {}\n", public_key_of(21)),
    };
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let status = run_reporting_failure(
        list_cards(Some(cards_dir)).unwrap(),
        environment_under(Path::new("/nowhere-on-disk/base"), None),
        &registry,
        |_seed| {},
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(status, ExitStatus::Success);
    assert_eq!(
        String::from_utf8_lossy(&stdout),
        format!("ana\tana\t{}\n", public_key_of(21))
    );
    assert_eq!(stderr, Vec::<u8>::new());
}

#[test]
fn create_card_then_list_cards_shows_name_handle_and_public_key_of_spec_3_13() {
    let root = common::scratch_root(SCRATCH_PREFIX, "create_then_list").unwrap();
    let created = execute(&root, create_card("ana-card", "ana", None).unwrap(), 7);
    assert_eq!(created.status, ExitStatus::Success);
    assert_eq!(created.stdout, format!("{}\n", public_key_of(7)));
    assert_eq!(created.stderr, "");

    let listed = execute(&root, list_cards(None).unwrap(), 0);
    assert_eq!(listed.status, ExitStatus::Success);
    assert_eq!(
        listed.stdout,
        format!("ana-card\tana\t{}\n", public_key_of(7))
    );
    assert_eq!(listed.stderr, "");
}

#[test]
fn create_card_twice_refuses_and_keeps_the_first_card_of_spec_3_5() {
    let root = common::scratch_root(SCRATCH_PREFIX, "create_twice").unwrap();
    execute(&root, create_card("ana-card", "ana", None).unwrap(), 7);

    let second = execute(&root, create_card("ana-card", "bob", None).unwrap(), 9);
    assert_eq!(second.status, ExitStatus::Failure);
    assert_eq!(second.stdout, "");
    assert_eq!(
        second.stderr,
        format!(
            "{} already exists and was left as it is\n",
            cards_file(&root, "ana-card.yaml").display()
        )
    );

    let listed = execute(&root, list_cards(None).unwrap(), 0);
    assert_eq!(
        listed.stdout,
        format!("ana-card\tana\t{}\n", public_key_of(7))
    );
}

/// A file of the network's cards directory beneath a scratch root.
fn cards_file(root: &Path, file_name: &str) -> PathBuf {
    root.join("data/estafette/cards")
        .join(NETWORK)
        .join(file_name)
}

/// The key file of `ana-card` with no card beside it, as a creation killed between the two leaves them.
fn key_left_without_its_card(root: &Path, seed_byte: u8) -> io::Result<PathBuf> {
    let creation = create_card("ana-card", "ana", None).map_err(io::Error::other)?;
    execute(root, creation, seed_byte);
    fs::rename(
        cards_file(root, "ana-card.yaml"),
        root.join("card-never-written"),
    )?;
    Ok(cards_file(root, "ana-card.key"))
}

#[test]
fn create_card_writes_the_card_of_a_key_that_stands_alone_and_leaves_the_key_of_session_handed_decision_19()
 {
    let root = common::scratch_root(SCRATCH_PREFIX, "key_alone").unwrap();
    let key = key_left_without_its_card(&root, 7).unwrap();
    let left = (fs::read(&key).unwrap(), fs::metadata(&key).unwrap().ino());

    let completed = execute(&root, create_card("ana-card", "bob", None).unwrap(), 9);

    assert_eq!(completed.stderr, "");
    assert_eq!(completed.stdout, format!("{}\n", public_key_of(7)));
    assert_eq!(
        execute(&root, list_cards(None).unwrap(), 0).stdout,
        format!("ana-card\tbob\t{}\n", public_key_of(7))
    );
    assert!(
        (fs::read(&key).unwrap(), fs::metadata(&key).unwrap().ino()) == left,
        "the key that stood was replaced"
    );
}

#[test]
fn create_card_replaces_a_key_file_that_holds_no_key_of_session_handed_decision_19() {
    let half_a_key = "7".repeat(31);
    let no_key = "g".repeat(64);
    for (case, left) in ["", &half_a_key, &no_key].into_iter().enumerate() {
        let root = common::scratch_root(SCRATCH_PREFIX, &format!("no_key_{case}")).unwrap();
        let key = key_left_without_its_card(&root, 7).unwrap();
        fs::write(&key, left).unwrap();

        let made = execute(&root, create_card("ana-card", "bob", None).unwrap(), 9);

        assert_eq!(made.stderr, "", "{left:?}");
        assert_eq!(made.stdout, format!("{}\n", public_key_of(9)), "{left:?}");
        assert_eq!(
            fs::read_to_string(&key).unwrap(),
            format!("{}\n", "09".repeat(SEED_BYTES)),
            "{left:?}"
        );
        assert_eq!(
            execute(&root, list_cards(None).unwrap(), 0).stdout,
            format!("ana-card\tbob\t{}\n", public_key_of(9)),
            "{left:?}"
        );
    }
}

#[test]
fn create_card_refuses_a_key_others_may_read_naming_it_and_leaves_its_mode_of_session_handed_decision_19()
 {
    for mode in [0o644, 0o640, 0o400] {
        let root = common::scratch_root(SCRATCH_PREFIX, &format!("loose_key_{mode:o}")).unwrap();
        let key = key_left_without_its_card(&root, 7).unwrap();
        let left = fs::read(&key).unwrap();
        fs::set_permissions(&key, fs::Permissions::from_mode(mode)).unwrap();

        let refused = execute(&root, create_card("ana-card", "ana", None).unwrap(), 9);

        assert_eq!(refused.status, ExitStatus::Failure);
        assert_eq!(
            refused.stderr,
            format!(
                "cannot use the key file {}, which stands without its card: the card's key file has permissions {mode:04o}; only 0600 is accepted: run `chmod 600 '{}'`\n",
                key.display(),
                key.display()
            )
        );
        assert!(fs::read(&key).unwrap() == left, "the key was replaced");
        assert_eq!(
            fs::metadata(&key).unwrap().permissions().mode() & 0o777,
            mode
        );
        assert!(!cards_file(&root, "ana-card.yaml").exists());
    }
}

#[test]
fn create_card_names_once_a_directory_that_stands_at_the_key_files_name() {
    let root = common::scratch_root(SCRATCH_PREFIX, "directory_at_the_key").unwrap();
    let key = key_left_without_its_card(&root, 7).unwrap();
    fs::rename(&key, key.with_extension("set-aside")).unwrap();
    fs::create_dir(&key).unwrap();

    let refused = execute(&root, create_card("ana-card", "ana", None).unwrap(), 9);

    assert_eq!(
        refused.stderr,
        format!(
            "cannot use the key file {}, which stands without its card: the card's key file is not a regular file\n",
            key.display()
        )
    );
}

#[test]
fn create_card_keeps_a_file_whose_whole_key_other_bytes_surround_and_names_it_of_session_handed_decision_19()
 {
    let whole_key = "07".repeat(SEED_BYTES);
    let (first_line, second_line) = whole_key.split_at(SEED_BYTES);
    let marked_utf_16: Vec<u8> = format!("\u{feff}{whole_key}\r\n")
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let cases = [
        (
            format!("{whole_key}\r\n").into_bytes(),
            KEY_AMONG_OTHER_BYTES,
        ),
        (
            format!("{whole_key}\n\n").into_bytes(),
            KEY_AMONG_OTHER_BYTES,
        ),
        (
            format!("\n{whole_key}\n").into_bytes(),
            KEY_AMONG_OTHER_BYTES,
        ),
        (
            format!("{whole_key} the key of ana, moved here by hand\n").into_bytes(),
            KEY_AMONG_OTHER_BYTES,
        ),
        (
            format!("\n\n\n{whole_key}\n").into_bytes(),
            KEY_AMONG_OTHER_BYTES,
        ),
        (
            format!("\u{feff}{whole_key}\n").into_bytes(),
            KEY_AMONG_OTHER_BYTES,
        ),
        (
            format!("seed: {whole_key}\n").into_bytes(),
            KEY_AMONG_OTHER_BYTES,
        ),
        (
            format!("\"{whole_key}\"\n").into_bytes(),
            KEY_AMONG_OTHER_BYTES,
        ),
        (format!("{whole_key}00").into_bytes(), KEY_AMONG_OTHER_BYTES),
        (marked_utf_16, KEY_AMONG_OTHER_BYTES),
        (
            format!("{first_line}\n{second_line}\n").into_bytes(),
            KEY_AMONG_OTHER_BYTES,
        ),
        (
            format!("{}{whole_key}\n", " ".repeat(MORE_THAN_A_KEY_FILE_IS_READ)).into_bytes(),
            KEY_FILE_TOO_LONG,
        ),
    ];
    let mut told_otherwise = Vec::new();
    for (case, (left, cause)) in cases.into_iter().enumerate() {
        let root = common::scratch_root(SCRATCH_PREFIX, &format!("noisy_key_{case}")).unwrap();
        let key = key_left_without_its_card(&root, 7).unwrap();
        fs::write(&key, &left).unwrap();

        let refused = execute(&root, create_card("ana-card", "ana", None).unwrap(), 9);

        let expected = format!(
            "cannot use the key file {}, which stands without its card: {cause}\n",
            key.display()
        );
        let is_kept = fs::read(&key).unwrap() == left;
        if refused.stderr != expected || !is_kept {
            told_otherwise.push((case, is_kept, refused.stderr));
        }
    }
    assert!(
        told_otherwise.is_empty(),
        "(case, the file is kept, what was told): {told_otherwise:#?}"
    );
}

#[test]
fn create_card_honors_the_cards_dir_flag_of_spec_3_3() {
    let root = common::scratch_root(SCRATCH_PREFIX, "flag_override").unwrap();
    let flagged = root.join("flagged");
    let created = execute(
        &root,
        create_card("ana-card", "ana", Some(flagged.clone())).unwrap(),
        7,
    );
    assert_eq!(created.status, ExitStatus::Success);
    assert!(flagged.join(NETWORK).join("ana-card.yaml").is_file());
    assert!(flagged.join(NETWORK).join("ana-card.key").is_file());
    assert!(!root.join("data/estafette/cards").exists());

    let listed = execute(&root, list_cards(Some(flagged)).unwrap(), 0);
    assert_eq!(
        listed.stdout,
        format!("ana-card\tana\t{}\n", public_key_of(7))
    );
    assert_eq!(execute(&root, list_cards(None).unwrap(), 0).stdout, "");
}

#[test]
fn list_cards_honors_the_cards_dir_variable_of_spec_3_3() {
    let root = common::scratch_root(SCRATCH_PREFIX, "variable_override").unwrap();
    let from_variable = root.join("from-variable");
    let created = execute_with_environment(
        environment_under(&root, Some(&from_variable)),
        create_card("ana-card", "ana", None).unwrap(),
        7,
    );
    assert_eq!(created.status, ExitStatus::Success);
    assert!(from_variable.join(NETWORK).join("ana-card.yaml").is_file());

    let listed = execute_with_environment(
        environment_under(&root, Some(&from_variable)),
        list_cards(None).unwrap(),
        0,
    );
    assert_eq!(
        listed.stdout,
        format!("ana-card\tana\t{}\n", public_key_of(7))
    );
}

#[test]
fn create_card_allows_the_reserved_operator_name_of_spec_3_13() {
    let root = common::scratch_root(SCRATCH_PREFIX, "operator_card").unwrap();
    let created = execute(&root, create_card("operator", "operator", None).unwrap(), 3);
    assert_eq!(created.status, ExitStatus::Success);
    assert_eq!(
        execute(&root, list_cards(None).unwrap(), 0).stdout,
        format!("operator\toperator\t{}\n", public_key_of(3))
    );
}

#[test]
fn list_cards_prints_one_line_per_card_in_card_name_order() {
    let root = common::scratch_root(SCRATCH_PREFIX, "list_order").unwrap();
    for (index, (card, handle)) in [("zed", "zed"), ("ana", "ana-one"), ("mid", "mid")]
        .into_iter()
        .enumerate()
    {
        let seed_byte = u8::try_from(index + 10).unwrap();
        assert_eq!(
            execute(&root, create_card(card, handle, None).unwrap(), seed_byte).status,
            ExitStatus::Success
        );
    }
    assert_eq!(
        execute(&root, list_cards(None).unwrap(), 0).stdout,
        format!(
            "ana\tana-one\t{}\nmid\tmid\t{}\nzed\tzed\t{}\n",
            public_key_of(11),
            public_key_of(12),
            public_key_of(10)
        )
    );
}

#[test]
fn list_cards_fails_naming_a_card_file_whose_name_is_outside_the_handle_grammar_of_spec_3_3() {
    let root = common::scratch_root(SCRATCH_PREFIX, "bad_card_file_name").unwrap();
    execute(&root, create_card("ana", "ana", None).unwrap(), 7);
    let misnamed = root
        .join("data/estafette/cards")
        .join(NETWORK)
        .join("ana_card.yaml");
    fs::write(&misnamed, "handle: ana\n").unwrap();

    let listed = execute(&root, list_cards(None).unwrap(), 0);
    assert_eq!(listed.status, ExitStatus::Failure);
    assert_eq!(listed.stdout, "");
    assert_eq!(
        listed.stderr,
        format!(
            "{} is not a valid card name: a name starts with a lowercase letter and holds only lowercase letters, digits and hyphens, at most 32 characters\n",
            misnamed.display()
        )
    );
}

fn list_canned_card(card_text: String) -> Result<Outcome, HandleError> {
    let cards_dir = PathBuf::from("/nowhere-on-disk/cards");
    let registry = CannedRegistry {
        card_file: cards_dir.join(NETWORK).join("ana.yaml"),
        card_text,
    };
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let status = run_reporting_failure(
        list_cards(Some(cards_dir))?,
        environment_under(Path::new("/nowhere-on-disk/base"), None),
        &registry,
        |_seed| {},
        &mut stdout,
        &mut stderr,
    );
    Ok(Outcome {
        status,
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

#[test]
fn five_tools_decision_19_list_cards_refuses_no_card_for_the_handle_its_file_holds_or_lacks() {
    for (handle_line, listed_handle) in [
        ("handle: Not A Name\n", "Not A Name"),
        ("handle: 9\thandle\n", "9\\thandle"),
        ("", "ana"),
    ] {
        let listed =
            list_canned_card(format!("{handle_line}public_key: {}\n", public_key_of(21))).unwrap();

        assert_eq!(listed.stderr, "", "{handle_line}");
        assert_eq!(listed.status, ExitStatus::Success, "{handle_line}");
        assert_eq!(
            listed.stdout,
            format!("ana\t{listed_handle}\t{}\n", public_key_of(21)),
        );
    }
}

#[test]
fn list_cards_refuses_a_card_naming_another_network_of_spec_3_5() {
    let listed = list_canned_card(format!(
        "handle: ana\npublic_key: {}\nnetwork: other\n",
        public_key_of(21)
    ))
    .unwrap();
    assert_eq!(listed.status, ExitStatus::Failure);
    assert_eq!(listed.stdout, "");
    assert!(
        listed.stderr.contains("names network other"),
        "{}",
        listed.stderr
    );
}

#[test]
fn list_cards_names_the_invalid_card_file_and_fails() {
    let root = common::scratch_root(SCRATCH_PREFIX, "invalid_card").unwrap();
    execute(&root, create_card("ana", "ana", None).unwrap(), 7);
    let broken = root
        .join("data/estafette/cards")
        .join(NETWORK)
        .join("bad.yaml");
    fs::write(&broken, "handle: bad\n").unwrap();

    let listed = execute(&root, list_cards(None).unwrap(), 0);
    assert_eq!(listed.status, ExitStatus::Failure);
    assert_eq!(listed.stdout, "");
    assert_eq!(
        listed.stderr,
        format!(
            "{} is not a valid card: card has no `public_key`\n",
            broken.display()
        )
    );
}
