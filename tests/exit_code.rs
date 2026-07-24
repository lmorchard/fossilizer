use std::process::Command;

/// The CLI must exit with a non-zero status when a command fails, so that
/// callers (shell scripts, cron, docker-compose) can detect failures.
///
/// We trigger a deterministic, offline error by importing a file that does not
/// exist. `APP_DATA_PATH`/`APP_BUILD_PATH` are pointed at a temp dir so the run
/// leaves nothing behind in the repo.
#[test]
fn exits_nonzero_when_command_fails() {
    let tmp = std::env::temp_dir().join("fossilizer-exit-code-test");

    let result = Command::new(env!("CARGO_BIN_EXE_fossilizer"))
        .env("APP_DATA_PATH", tmp.join("data"))
        .env("APP_BUILD_PATH", tmp.join("build"))
        .arg("import")
        .arg("/nonexistent/definitely-not-a-real-export.tar.gz")
        .status();

    let status = match result {
        Ok(status) => status,
        // ENOEXEC (Unix raw OS error 8): the target binary can't be exec'd on
        // this host. This happens on cross-compiled targets run under an
        // explicit qemu wrapper, where a nested exec of the target binary isn't
        // routed through the emulator. Nothing to assert about exit codes there,
        // so skip rather than fail. Gated to Unix because error code 8 means
        // something else on Windows (and Windows builds are native, so they
        // always exec) — we must not mask a real Windows execution failure.
        #[cfg(unix)]
        Err(e) if e.raw_os_error() == Some(8) => {
            eprintln!("skipping: cannot exec the (cross-compiled) fossilizer binary: {e}");
            return;
        }
        Err(e) => panic!("failed to run the fossilizer binary: {e}"),
    };

    assert!(
        !status.success(),
        "expected a non-zero exit status when the command fails, got {status:?}"
    );
}
