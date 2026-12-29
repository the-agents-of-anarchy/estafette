set shell := ["bash", "-euo", "pipefail", "-c"]
set working-directory := '..'

suite_script := source_directory() + '/vendored-suite.py'
features_of_the_tests := "test-utils"

[doc("Run the vendored iroh-gossip crate's own tests and lints on a scratch copy built at the versions the workspace Cargo.lock resolves and on the vendored iroh; takes the heavy gate's machine-wide lock, prints the iroh, tokio and noq versions it ran with and every test result line, and exits nonzero on a failed test, a lint error, or a version that differs from the workspace lock; the tree and the crate's own lock stay untouched; no other recipe calls it")]
[group('verify')]
gossip-suite:
    python3 -I {{ quote(suite_script) }} iroh-gossip {{ features_of_the_tests }}

[doc("Run the vendored iroh crate's own tests and lints, those that the published crate carries, in the way of `gossip-suite`")]
[group('verify')]
iroh-suite:
    python3 -I {{ quote(suite_script) }} iroh {{ features_of_the_tests }}
