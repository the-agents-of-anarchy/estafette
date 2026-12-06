//! The environment that names the three base directories of a scratch root, shared by the tests of the library and of the binary, each including it beside its own names of the three variables.

use std::ffi::OsString;
use std::path::Path;

use super::{CONFIG_HOME_VARIABLE, DATA_HOME_VARIABLE, RUNTIME_DIRECTORY_VARIABLE};

/// The directory under a scratch root that the config base is named as, one letter long like each base, since an inbox socket's path beneath the runtime base must fit the system's socket path limit.
pub const CONFIG_BASE_UNDER_ROOT: &str = "c";
/// The directory under a scratch root that the data base is named as.
pub const DATA_BASE_UNDER_ROOT: &str = "d";
/// The directory under a scratch root that the runtime base is named as.
pub const RUNTIME_BASE_UNDER_ROOT: &str = "r";

/// The environment that names a config, a data and a runtime base directory under the root.
pub fn scratch_environment(root: &Path) -> impl Fn(&str) -> Option<OsString> + use<> {
    let base = |name: &str| root.join(name).into_os_string();
    let config = base(CONFIG_BASE_UNDER_ROOT);
    let data = base(DATA_BASE_UNDER_ROOT);
    let runtime = base(RUNTIME_BASE_UNDER_ROOT);
    move |name| match name {
        CONFIG_HOME_VARIABLE => Some(config.clone()),
        DATA_HOME_VARIABLE => Some(data.clone()),
        RUNTIME_DIRECTORY_VARIABLE => Some(runtime.clone()),
        _ => None,
    }
}
