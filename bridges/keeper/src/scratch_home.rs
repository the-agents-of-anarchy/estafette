//! The environment that names every base directory of the keeper's under a scratch root.

use std::ffi::OsString;
use std::path::Path;

use estafette_trace::{CONFIG_HOME_VARIABLE, Variable};

/// The directory under a scratch root that the config base is named as.
pub const CONFIG_BASE_UNDER_ROOT: &str = "c";

/// The environment that names a config, a data and a runtime base directory under the root.
pub fn scratch_environment(root: &Path) -> impl Fn(Variable) -> Option<OsString> + use<> {
    let config = root.join(CONFIG_BASE_UNDER_ROOT).into_os_string();
    let of_every_program = crate::scratch_environment::scratch_environment(root);
    move |variable| match variable {
        CONFIG_HOME_VARIABLE => Some(config.clone()),
        other => of_every_program(other),
    }
}
