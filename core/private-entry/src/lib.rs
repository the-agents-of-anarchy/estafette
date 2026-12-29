mod core_dump;
mod directory;
mod entry;
mod files;
#[cfg(test)]
#[path = "../../tests/common/fresh_directory.rs"]
mod fresh_directory;
mod line_characters;
mod modes;
mod open_files;
#[cfg(test)]
#[path = "../../tests/common/remove_scratch.rs"]
mod remove_scratch;
mod shell_word;
#[cfg(test)]
#[path = "../../tests/common/this_process_directory.rs"]
mod this_process_directory;

pub use core_dump::forbid_core_dumps;
pub use directory::{
    DirectoryFinding, ExistingDirectoryRefused, ITSELF_FROM_INSIDE, create_private_directory,
    is_directory_open_beyond_its_owner, is_unsafe_directory, refuse_unsafe_standing_directory,
    require_private_directory,
};
pub use entry::{
    EntryFacts, EntryKind, ProcessUserUnknown, UntrustedEntry, process_user_id, same_entry,
};
pub use files::{
    LeftBehind, Leftover, create_new_owner_only_file, create_unique_temporary_file,
    numbered_temporary_path, open_without_waiting, remove_file_if_present, with_cleanup_outcome,
    write_atomically, write_atomically_where, write_new_file_atomically, write_new_file_by_way_of,
};
pub use line_characters::breaks_or_turns_a_line;
pub use modes::{OWNER_ONLY_FILE_MODE, PERMISSION_BITS_MASK};
pub use open_files::{OPEN_FILES_ENOUGH_FOR_A_LONG_SESSION, raise_open_file_limit};
pub use shell_word::shell_word;
