#[cfg(test)]
#[path = "common/fresh_directory.rs"]
mod fresh_directory;
#[cfg(test)]
#[path = "support/gated_endpoint.rs"]
mod gated_endpoint;
#[cfg(test)]
#[path = "common/remove_scratch.rs"]
mod remove_scratch;
#[path = "common/this_process_directory.rs"]
mod this_process_directory;

/// What iroh writes into the raw trace file when a router's shutdown is left at its bound, in a process of its own.
#[cfg(test)]
mod router_left_at_its_bound {
    use std::ffi::OsString;
    use std::fs;
    use std::future::Future;
    use std::sync::Arc;

    use estafette::crypto::{NetworkKeys, NetworkSecret};
    use estafette::dirs::{DirectoryFilesystem, OperatingSystemFilesystem, TraceDirectory};
    use estafette::event::{EventName, TraceLineName};
    use estafette::net::endpoint::{DIRECT_ALPN, RouterShutdownFailure};
    use estafette::trace::iroh_lines::install;
    use estafette::trace::{
        RUN_ID_BYTES, RunId, Trace, TraceBounds, TraceClocks, TraceEffects, TraceStop,
    };
    use iroh::SecretKey;
    use iroh::endpoint::Connection;
    use iroh::protocol::{AcceptError, ProtocolHandler};
    use serde_json::Value;

    use super::gated_endpoint::{bind_gated_endpoint, unrecorded_connections};
    use super::remove_scratch::remove_scratch;
    use super::this_process_directory::fresh_directory_of_this_process_in;

    const RUN_BYTES: [u8; RUN_ID_BYTES] = [0x0f, 0x1e, 0x2d, 0x3c, 0x4b, 0x5a, 0x69, 0x78];
    const DATA_HOME_VARIABLE: &str = "XDG_DATA_HOME";
    const SECRET_BYTES: [u8; 32] = [7; 32];
    const KEY_SEED: [u8; 32] = [9; 32];

    #[derive(Debug)]
    struct ShutdownNeverEnds;

    impl ProtocolHandler for ShutdownNeverEnds {
        fn accept(
            &self,
            _connection: Connection,
        ) -> impl Future<Output = Result<(), AcceptError>> + Send {
            std::future::ready(Ok(()))
        }

        async fn shutdown(&self) {
            std::future::pending::<()>().await;
        }
    }

    /// Names iroh would write if it reported a shutdown or a close, which the step at the bound observed to write none of.
    const SHUTDOWN_WORDS: [&str; 2] = ["shut", "clos"];

    #[test]
    fn spec_3_13_a_router_left_at_the_shutdown_bound_writes_no_iroh_line_naming_a_shutdown_or_a_close()
     {
        let root = fresh_directory_of_this_process_in(
            &std::env::temp_dir(),
            "estafette-router-left-at-its-bound",
        )
        .unwrap();
        let data_home = root.join("data");
        let directory = TraceDirectory::resolve(&move |name: &str| {
            (name == DATA_HOME_VARIABLE).then(|| OsString::from(&data_home))
        })
        .unwrap();
        let filesystem = OperatingSystemFilesystem::of_this_process().unwrap();
        let trace = Arc::new(
            Trace::start(
                &directory,
                &|path| filesystem.create_private_directory(path),
                RunId::from_random_bytes(RUN_BYTES),
                &TraceEffects::of_the_operating_system(TraceClocks {
                    monotonic_ms: Arc::new(|| 0),
                    wall_ms: Arc::new(|| 0),
                }),
                TraceBounds::SPEC,
            )
            .unwrap(),
        );
        install(Arc::clone(&trace)).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let keys = NetworkKeys::derive(&NetworkSecret::from_bytes(SECRET_BYTES));
        let endpoint = bind_gated_endpoint(
            runtime.handle(),
            SecretKey::from_bytes(&KEY_SEED),
            *keys.gate_key(),
            Vec::new(),
            |_closing| {},
            unrecorded_connections(),
        );
        let outcome = runtime.block_on(async {
            let router = endpoint
                .endpoint()
                .start_router(|protocols| protocols.accept(DIRECT_ALPN, ShutdownNeverEnds));
            router.shut_down_within_bound().await
        });
        assert!(
            matches!(outcome, Err(RouterShutdownFailure::LeftAtItsBound { .. })),
            "{outcome:?}"
        );
        drop(endpoint);
        drop(runtime);
        let files = trace.files();
        assert!(matches!(
            trace.finish(),
            [TraceStop::Drained, TraceStop::Drained]
        ));
        let raw = fs::read_to_string(&files.raw).unwrap();
        let iroh_lines: Vec<Value> = raw
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|line| line["event"] == TraceLineName::IrohLine.as_str())
            .collect();
        for line in &iroh_lines {
            let text = line.to_string().to_lowercase();
            assert!(
                SHUTDOWN_WORDS.iter().all(|word| !text.contains(word)),
                "an iroh line names a shutdown or a close: {text}"
            );
        }
        remove_scratch(&root).unwrap();
    }
}
