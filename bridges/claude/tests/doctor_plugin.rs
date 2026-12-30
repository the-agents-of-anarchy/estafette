use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};

#[path = "../../../core/tests/common/bounded_command.rs"]
mod bounded_command;
#[path = "../../../core/tests/common/fresh_directory.rs"]
mod fresh_directory;
#[path = "../../../core/tests/common/fresh_root_for_a_socket.rs"]
mod fresh_root_for_a_socket;
#[path = "../../../core/tests/common/remove_scratch.rs"]
mod remove_scratch;
#[path = "../../../core/src/scratch_removal.rs"]
mod scratch_removal;
#[path = "../../../core/tests/common/this_process_directory.rs"]
mod this_process_directory;

const BRIDGE: &str = env!("CARGO_BIN_EXE_estafette-bridge-claude");
/// Where a system keeps the programs of its own, so that a test finds none of estafette's that the person's machine has.
const SYSTEM_PROGRAMS_PATH: &str = "/usr/bin:/bin";
const SHIPPED_PLUGIN_HOOKS: &str = include_str!("../plugin/hooks/hooks.json");
const SHIPPED_MARKETPLACE: &str = include_str!("../../../.claude-plugin/marketplace.json");
const PLUGIN: &str = "estafette@estafette";
const HOOK_CHECK: &str = "hook installed";

struct Session {
    root: PathBuf,
}

impl Session {
    fn new() -> io::Result<Self> {
        let scratch = fresh_root_for_a_socket::fresh_root_for_a_socket("ebdp")?;
        let session = Self {
            root: fs::canonicalize(scratch)?,
        };
        fs::create_dir_all(session.project())?;
        Ok(session)
    }

    fn config(&self) -> PathBuf {
        self.root.join("claude")
    }

    fn project(&self) -> PathBuf {
        self.root.join("project")
    }

    fn cached_plugin(&self) -> PathBuf {
        self.config()
            .join("plugins/cache/estafette/estafette")
            .join(env!("CARGO_PKG_VERSION"))
    }

    fn write(path: &Path, text: &str) -> io::Result<()> {
        if let Some(directory) = path.parent() {
            fs::create_dir_all(directory)?;
        }
        fs::write(path, text)
    }

    fn enable_in(settings_file: &Path, enabled: bool) -> io::Result<()> {
        Self::write(
            settings_file,
            &format!(r#"{{"enabledPlugins":{{"{PLUGIN}":{enabled}}}}}"#),
        )
    }

    fn enable_for_the_user(&self) -> io::Result<()> {
        Self::enable_in(&self.config().join("settings.json"), true)
    }

    fn record_installation(&self, scope_fields: &str) -> io::Result<()> {
        Self::write(
            &self.config().join("plugins/installed_plugins.json"),
            &format!(
                r#"{{"version":2,"plugins":{{"{PLUGIN}":[{{{scope_fields},"installPath":"{}","version":"{}"}}]}}}}"#,
                self.cached_plugin().display(),
                env!("CARGO_PKG_VERSION")
            ),
        )
    }

    fn install_for_the_user_with_hooks(&self, hooks: &str) -> io::Result<()> {
        self.record_installation(r#""scope":"user""#)?;
        Self::write(&self.cached_plugin().join("hooks/hooks.json"), hooks)
    }

    fn hook_line(&self) -> io::Result<String> {
        let output = Command::new(BRIDGE)
            .env_clear()
            .env("PATH", SYSTEM_PROGRAMS_PATH)
            .env("HOME", &self.root)
            .env("CLAUDE_CONFIG_DIR", self.config())
            .current_dir(self.project())
            .arg("doctor")
            .output_within(COMMAND_ENDS_WITHIN)?;
        let report = String::from_utf8_lossy(&output.stdout);
        report
            .lines()
            .find(|line| line.contains(HOOK_CHECK))
            .map(str::to_owned)
            .ok_or_else(|| io::Error::other(format!("no hook line in: {report}")))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        scratch_removal::remove_when_the_test_ends(&self.root);
    }
}

fn passed_by_the_plugin(hooks_file: &Path) -> String {
    format!(
        "ok    {HOOK_CHECK}: by plugin {PLUGIN}, {}",
        hooks_file.display()
    )
}

#[test]
fn claude_code_plugin_7_an_enabled_plugin_with_the_shipped_hooks_file_passes_the_hook_check_by_name()
 {
    let session = Session::new().unwrap();
    session.enable_for_the_user().unwrap();
    session
        .install_for_the_user_with_hooks(SHIPPED_PLUGIN_HOOKS)
        .unwrap();

    assert_eq!(
        session.hook_line().unwrap(),
        passed_by_the_plugin(&session.cached_plugin().join("hooks/hooks.json"))
    );
}

fn failed_the_hook_check() -> String {
    format!(
        "FAIL  {HOOK_CHECK}: no SessionStart hook in the user, project or local settings, and no enabled plugin, starts estafette-bridge-claude"
    )
}

#[test]
fn claude_code_plugin_7_an_installed_plugin_the_user_disabled_fails_the_hook_check() {
    let session = Session::new().unwrap();
    Session::enable_in(&session.config().join("settings.json"), false).unwrap();
    session
        .install_for_the_user_with_hooks(SHIPPED_PLUGIN_HOOKS)
        .unwrap();

    assert_eq!(session.hook_line().unwrap(), failed_the_hook_check());
}

#[test]
fn claude_code_plugin_7_a_plugin_the_local_settings_disable_over_the_user_fails_the_hook_check() {
    let session = Session::new().unwrap();
    session.enable_for_the_user().unwrap();
    Session::enable_in(
        &session.project().join(".claude/settings.local.json"),
        false,
    )
    .unwrap();
    session
        .install_for_the_user_with_hooks(SHIPPED_PLUGIN_HOOKS)
        .unwrap();

    assert_eq!(session.hook_line().unwrap(), failed_the_hook_check());
}

#[test]
fn claude_code_plugin_7_a_plugin_installed_for_another_project_alone_fails_the_hook_check() {
    let session = Session::new().unwrap();
    session.enable_for_the_user().unwrap();
    session
        .record_installation(&format!(
            r#""scope":"project","projectPath":"{}""#,
            session.root.join("another-project").display()
        ))
        .unwrap();
    Session::write(
        &session.cached_plugin().join("hooks/hooks.json"),
        SHIPPED_PLUGIN_HOOKS,
    )
    .unwrap();

    assert_eq!(session.hook_line().unwrap(), failed_the_hook_check());
}

#[test]
fn claude_code_plugin_7_a_plugin_installed_and_enabled_for_this_project_passes_the_hook_check() {
    let session = Session::new().unwrap();
    Session::enable_in(&session.project().join(".claude/settings.json"), true).unwrap();
    session
        .record_installation(&format!(
            r#""scope":"project","projectPath":"{}""#,
            session.project().display()
        ))
        .unwrap();
    Session::write(
        &session.cached_plugin().join("hooks/hooks.json"),
        SHIPPED_PLUGIN_HOOKS,
    )
    .unwrap();

    assert_eq!(
        session.hook_line().unwrap(),
        passed_by_the_plugin(&session.cached_plugin().join("hooks/hooks.json"))
    );
}

#[test]
fn claude_code_plugin_7_an_enabled_plugin_whose_hooks_do_not_start_the_bridge_fails_the_hook_check()
{
    let session = Session::new().unwrap();
    session.enable_for_the_user().unwrap();
    session
        .install_for_the_user_with_hooks(
            r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"sh \"${CLAUDE_PLUGIN_ROOT}/estafette.sh\" server"}]}]}}"#,
        )
        .unwrap();

    assert_eq!(session.hook_line().unwrap(), failed_the_hook_check());
}

#[test]
fn claude_code_plugin_7_a_plugin_of_a_directory_marketplace_passes_by_the_hooks_file_read_in_place()
{
    let session = Session::new().unwrap();
    session.enable_for_the_user().unwrap();
    session
        .install_for_the_user_with_hooks(r#"{"hooks":{}}"#)
        .unwrap();
    let marketplace = session.root.join("checkout");
    Session::write(
        &session.config().join("plugins/known_marketplaces.json"),
        &format!(
            r#"{{"estafette":{{"source":{{"source":"directory","path":"{0}"}},"installLocation":"{0}"}}}}"#,
            marketplace.display()
        ),
    )
    .unwrap();
    Session::write(
        &marketplace.join(".claude-plugin/marketplace.json"),
        SHIPPED_MARKETPLACE,
    )
    .unwrap();
    let hooks_file = marketplace.join("bridges/claude/plugin/hooks/hooks.json");
    Session::write(&hooks_file, SHIPPED_PLUGIN_HOOKS).unwrap();

    assert_eq!(
        session.hook_line().unwrap(),
        passed_by_the_plugin(&hooks_file)
    );
}

fn unverified_the_hook_check(note: &str) -> String {
    format!("UNVERIFIED {HOOK_CHECK}: {note}")
}

#[test]
fn claude_code_plugin_7_an_installation_record_that_is_not_json_leaves_the_hook_check_unverified() {
    let session = Session::new().unwrap();
    session.enable_for_the_user().unwrap();
    let record = session.config().join("plugins/installed_plugins.json");
    Session::write(&record, "{").unwrap();

    assert_eq!(
        session.hook_line().unwrap(),
        unverified_the_hook_check(&format!(
            "{} does not hold the JSON expected of it",
            record.display()
        ))
    );
}

#[test]
fn claude_code_plugin_7_an_installation_record_that_cannot_be_read_leaves_the_hook_check_unverified()
 {
    let session = Session::new().unwrap();
    session.enable_for_the_user().unwrap();
    let record = session.config().join("plugins/installed_plugins.json");
    fs::create_dir_all(&record).unwrap();

    assert_eq!(
        session.hook_line().unwrap(),
        unverified_the_hook_check(&format!("{} (the file cannot be read)", record.display()))
    );
}

#[test]
fn claude_code_plugin_7_a_plugin_hooks_file_that_is_not_json_leaves_the_hook_check_unverified() {
    let session = Session::new().unwrap();
    session.enable_for_the_user().unwrap();
    session.install_for_the_user_with_hooks("{").unwrap();

    assert_eq!(
        session.hook_line().unwrap(),
        unverified_the_hook_check(&format!(
            "{} does not hold the JSON expected of it",
            session.cached_plugin().join("hooks/hooks.json").display()
        ))
    );
}

#[test]
fn claude_code_plugin_7_settings_that_are_not_json_leave_the_hook_check_unverified() {
    let session = Session::new().unwrap();
    let settings = session.config().join("settings.json");
    Session::write(&settings, "{").unwrap();

    assert_eq!(
        session.hook_line().unwrap(),
        unverified_the_hook_check(&format!(
            "{} is not valid settings JSON",
            settings.display()
        ))
    );
}

#[test]
fn claude_code_plugin_7_a_settings_hook_passes_with_its_own_line_beside_a_broken_plugin_record() {
    let session = Session::new().unwrap();
    session.enable_for_the_user().unwrap();
    Session::write(
        &session.config().join("plugins/installed_plugins.json"),
        "{",
    )
    .unwrap();
    Session::write(
        &session.project().join(".claude/settings.json"),
        include_str!("../hooks/session-start.json"),
    )
    .unwrap();

    assert_eq!(session.hook_line().unwrap(), format!("ok    {HOOK_CHECK}"));
}

#[test]
fn claude_code_plugin_7_a_broken_neighbouring_plugin_does_not_hide_the_one_that_starts_the_bridge()
{
    let session = Session::new().unwrap();
    let neighbour = session.root.join("neighbour");
    Session::write(&neighbour.join("hooks/hooks.json"), "{").unwrap();
    Session::write(
        &session.config().join("settings.json"),
        &format!(r#"{{"enabledPlugins":{{"a-neighbour@elsewhere":true,"{PLUGIN}":true}}}}"#),
    )
    .unwrap();
    Session::write(
        &session.config().join("plugins/installed_plugins.json"),
        &format!(
            r#"{{"plugins":{{"a-neighbour@elsewhere":[{{"installPath":"{}"}}],"{PLUGIN}":[{{"installPath":"{}"}}]}}}}"#,
            neighbour.display(),
            session.cached_plugin().display()
        ),
    )
    .unwrap();
    Session::write(
        &session.cached_plugin().join("hooks/hooks.json"),
        SHIPPED_PLUGIN_HOOKS,
    )
    .unwrap();

    assert_eq!(
        session.hook_line().unwrap(),
        passed_by_the_plugin(&session.cached_plugin().join("hooks/hooks.json"))
    );
}

impl Session {
    fn checkout(&self) -> PathBuf {
        self.root.join("local-marketplace")
    }

    fn add_local_marketplace(
        &self,
        source: &str,
        location: &Path,
        listing: &str,
        plugin_directory: &str,
    ) -> io::Result<PathBuf> {
        Self::write(
            &self.config().join("plugins/known_marketplaces.json"),
            &format!(
                r#"{{"estafette":{{"source":{{"source":"{source}","path":"{0}"}},"installLocation":"{0}"}}}}"#,
                location.display()
            ),
        )?;
        Self::write(
            &self.checkout().join(".claude-plugin/marketplace.json"),
            listing,
        )?;
        let hooks_file = self
            .checkout()
            .join(plugin_directory)
            .join("hooks/hooks.json");
        Self::write(&hooks_file, SHIPPED_PLUGIN_HOOKS)?;
        Ok(hooks_file)
    }
}

const SHIPPED_PLUGIN_DIRECTORY: &str = "bridges/claude/plugin";

#[test]
fn claude_code_plugin_7_a_local_marketplace_plugin_passes_the_hook_check_without_an_installation_record_for_this_project()
 {
    let session = Session::new().unwrap();
    session.enable_for_the_user().unwrap();
    let checkout = session.checkout();
    let hooks_file = session
        .add_local_marketplace(
            "directory",
            &checkout,
            SHIPPED_MARKETPLACE,
            SHIPPED_PLUGIN_DIRECTORY,
        )
        .unwrap();
    let another_project = format!(
        r#""scope":"project","projectPath":"{}""#,
        session.root.join("another-project").display()
    );

    assert_eq!(
        session.hook_line().unwrap(),
        passed_by_the_plugin(&hooks_file),
        "with no installation record"
    );
    session.record_installation(&another_project).unwrap();
    assert_eq!(
        session.hook_line().unwrap(),
        passed_by_the_plugin(&hooks_file),
        "with a record for another project alone"
    );
}

#[test]
fn claude_code_plugin_7_a_broken_record_that_two_enabled_plugins_need_is_reported_once() {
    let session = Session::new().unwrap();
    Session::write(
        &session.config().join("settings.json"),
        &format!(r#"{{"enabledPlugins":{{"a-neighbour@elsewhere":true,"{PLUGIN}":true}}}}"#),
    )
    .unwrap();
    let record = session.config().join("plugins/installed_plugins.json");
    Session::write(&record, "{").unwrap();

    assert_eq!(
        session.hook_line().unwrap(),
        unverified_the_hook_check(&format!(
            "{} does not hold the JSON expected of it",
            record.display()
        ))
    );
}

#[test]
fn claude_code_plugin_7_a_marketplace_added_by_its_json_file_passes_by_the_hooks_file_read_in_place()
 {
    let session = Session::new().unwrap();
    session.enable_for_the_user().unwrap();
    let listing_file = session.checkout().join(".claude-plugin/marketplace.json");
    let hooks_file = session
        .add_local_marketplace(
            "file",
            &listing_file,
            SHIPPED_MARKETPLACE,
            SHIPPED_PLUGIN_DIRECTORY,
        )
        .unwrap();

    for cached_hooks in [r#"{"hooks":{}}"#, SHIPPED_PLUGIN_HOOKS] {
        session
            .install_for_the_user_with_hooks(cached_hooks)
            .unwrap();
        assert_eq!(
            session.hook_line().unwrap(),
            passed_by_the_plugin(&hooks_file),
            "with the cached copy {cached_hooks}"
        );
    }
}

#[test]
fn claude_code_plugin_7_a_plugin_root_applies_to_bare_plugin_names_alone() {
    let session = Session::new().unwrap();
    session.enable_for_the_user().unwrap();
    let checkout = session.checkout();
    let hooks_file = session
        .add_local_marketplace(
            "directory",
            &checkout,
            r#"{"metadata":{"pluginRoot":"./plugins"},"plugins":[{"name":"estafette","source":"estafette"},{"name":"estafette-by-path","source":"./by-path"}]}"#,
            "plugins/estafette",
        )
        .unwrap();

    assert_eq!(
        session.hook_line().unwrap(),
        passed_by_the_plugin(&hooks_file)
    );

    let hooks_file_by_path = checkout.join("by-path/hooks/hooks.json");
    Session::write(&hooks_file_by_path, SHIPPED_PLUGIN_HOOKS).unwrap();
    Session::write(
        &session.config().join("settings.json"),
        r#"{"enabledPlugins":{"estafette-by-path@estafette":true}}"#,
    )
    .unwrap();
    assert_eq!(
        session.hook_line().unwrap(),
        format!(
            "ok    {HOOK_CHECK}: by plugin estafette-by-path@estafette, {}",
            hooks_file_by_path.display()
        )
    );
}

#[test]
fn claude_code_plugin_7_settings_that_cannot_be_read_leave_the_hook_check_unverified() {
    let session = Session::new().unwrap();
    let settings = session.config().join("settings.json");
    fs::create_dir_all(&settings).unwrap();

    assert_eq!(
        session.hook_line().unwrap(),
        unverified_the_hook_check(&format!("{} (the file cannot be read)", settings.display()))
    );
}

#[test]
fn claude_code_plugin_7_settings_that_cannot_be_read_do_not_hide_a_hook_or_a_plugin_that_passes() {
    let session = Session::new().unwrap();
    session.enable_for_the_user().unwrap();
    session
        .install_for_the_user_with_hooks(SHIPPED_PLUGIN_HOOKS)
        .unwrap();
    fs::create_dir_all(session.project().join(".claude/settings.local.json")).unwrap();

    assert_eq!(
        session.hook_line().unwrap(),
        passed_by_the_plugin(&session.cached_plugin().join("hooks/hooks.json"))
    );
    Session::write(
        &session.project().join(".claude/settings.json"),
        include_str!("../hooks/session-start.json"),
    )
    .unwrap();
    assert_eq!(session.hook_line().unwrap(), format!("ok    {HOOK_CHECK}"));
}

#[test]
fn claude_code_plugin_7_a_plugin_claude_code_copies_passes_by_the_hooks_file_of_the_installed_copy()
{
    let session = Session::new().unwrap();
    session.enable_for_the_user().unwrap();
    session
        .install_for_the_user_with_hooks(SHIPPED_PLUGIN_HOOKS)
        .unwrap();
    let installed_copy = passed_by_the_plugin(&session.cached_plugin().join("hooks/hooks.json"));
    let clone = session.checkout();
    Session::write(
        &session.config().join("plugins/known_marketplaces.json"),
        &format!(
            r#"{{"estafette":{{"source":{{"source":"github","repo":"the-agents-of-anarchy/estafette"}},"installLocation":"{}"}}}}"#,
            clone.display()
        ),
    )
    .unwrap();
    Session::write(
        &clone.join(".claude-plugin/marketplace.json"),
        SHIPPED_MARKETPLACE,
    )
    .unwrap();
    Session::write(
        &clone
            .join(SHIPPED_PLUGIN_DIRECTORY)
            .join("hooks/hooks.json"),
        r#"{"hooks":{}}"#,
    )
    .unwrap();
    assert_eq!(
        session.hook_line().unwrap(),
        installed_copy,
        "of a marketplace from GitHub"
    );

    session
        .add_local_marketplace(
            "directory",
            &clone,
            r#"{"plugins":[{"name":"estafette","source":{"source":"github","repo":"the-agents-of-anarchy/estafette"}}]}"#,
            SHIPPED_PLUGIN_DIRECTORY,
        )
        .unwrap();
    assert_eq!(
        session.hook_line().unwrap(),
        installed_copy,
        "of a local marketplace listing it from GitHub"
    );
}

#[test]
fn claude_code_plugin_7_the_installation_for_this_project_is_judged_over_the_one_for_every_project()
{
    let session = Session::new().unwrap();
    session.enable_for_the_user().unwrap();
    let for_every_project = session.root.join("for-every-project");
    let for_this_project = session.root.join("for-this-project");
    Session::write(
        &for_every_project.join("hooks/hooks.json"),
        r#"{"hooks":{}}"#,
    )
    .unwrap();
    Session::write(
        &for_this_project.join("hooks/hooks.json"),
        SHIPPED_PLUGIN_HOOKS,
    )
    .unwrap();
    Session::write(
        &session.config().join("plugins/installed_plugins.json"),
        &format!(
            r#"{{"plugins":{{"{PLUGIN}":[{{"scope":"user","installPath":"{}"}},{{"scope":"project","projectPath":"{}","installPath":"{}"}}]}}}}"#,
            for_every_project.display(),
            session.project().display(),
            for_this_project.display()
        ),
    )
    .unwrap();

    assert_eq!(
        session.hook_line().unwrap(),
        passed_by_the_plugin(&for_this_project.join("hooks/hooks.json"))
    );
}
