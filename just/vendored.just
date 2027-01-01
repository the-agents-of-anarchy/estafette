set shell := ["bash", "-euo", "pipefail", "-c"]
set working-directory := '..'

suite_script := source_directory() + '/vendored-suite.py'
features_of_the_tests := "test-utils"

[doc("Run the vendored iroh-gossip crate's own tests and lints on a scratch copy built at the versions the workspace Cargo.lock resolves and on the vendored iroh; takes the heavy gate's machine-wide lock, prints the iroh, tokio and noq versions it ran with and every test result line, and exits nonzero on a failed test, a lint error, or a version that differs from the workspace lock; the tree and the crate's own lock stay untouched; no other recipe calls it")]
[group('verify')]
gossip-suite:
    python3 -I {{ quote(suite_script) }} iroh-gossip {{ features_of_the_tests }}

[doc("Run the vendored iroh crate's own tests and lints, those that the published crate carries, in the way of `gossip-suite`; on GitHub's throwaway runner it first lets every user open the user namespaces that the crate's `patchbay` tests need, and nowhere else does it change the machine")]
[group('verify')]
iroh-suite: user-namespaces-open-on-a-runner
    python3 -I {{ quote(suite_script) }} iroh {{ features_of_the_tests }}

[doc("On GitHub's runner, lift the kernel's refusal of user namespaces to programs without a profile; anywhere else do nothing")]
[private]
user-namespaces-open-on-a-runner:
    @if [[ "${GITHUB_ACTIONS:-}" == true ]]; then sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0; fi
