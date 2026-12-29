# Contributing

The bridge is a Linux Rust application. Keep changes in Rust and keep the MCP and CLI surfaces consistent. The shared tool catalog lives in [src/action.rs](src/action.rs).

## Checks

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
```

The tests exercise MCP discovery over stdio, private socket communication, installer rollback, control references and local browser interaction. Browser tests use disposable profiles. They skip when a compatible Brave executable is unavailable.

For a full desktop run with Xvfb and the Brave desktop package installed, run the following.

```sh
BRAVE_TEST_X11=1 xvfb-run -a cargo test --locked --test brave isolated_brave
cargo test --locked systemd_reopens_saved_profile -- --ignored
```

The second check requires a running systemd user manager. It creates a temporary profile, closes the test browser, reopens that same profile through the user manager and checks that a second request reuses the process.

An additional opt-in check uses the actual Brave instance on port 9222. It opens one temporary background tab, submits synthetic values to a loopback server and closes that tab. Use a disposable session when possible.

```sh
cargo test --locked --test brave live_brave -- --ignored
```

## Review checklist

- Reproduce the change with a small test. Use the local form fixture for browser interactions.
- Check the CLI and the corresponding MCP tool. Keep error messages useful without including sensitive data.
- Preview installer changes and confirm removal preserves unrelated settings.
- Keep screenshots, local configuration, logs and profile data out of commits.
