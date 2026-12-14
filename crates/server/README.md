# Remote Come Troll server in Rust

From the repository root:

```sh
cargo run --release --locked -- serve --open
```

The executable embeds the browser client. `--open` mints a one-time owner code
and opens the panel; opening <http://127.0.0.1:8787> by hand shows the
authorization message because the request has no credential. The menu bar app's
**Open Web Console** does the same exchange. Use `--help` for discovery, profile,
port, and sharing options.

The menu and server read `~/.config/remote-come-troll/config.toml`. Use `rc-troll migrate-config` to preview imports from a prior server or Agent Board installation. The import preserves the effective identity path and paired devices.
To enable remote session discovery, set `remotes = ["office"]` using your own SSH alias. Use `--no-connect` for a loopback-only run. Use `--port` to override port 8787.

The running server watches the configuration file. Removing the default file restores the built-in defaults. An invalid edit or missing explicit `--config` file keeps the last valid settings. The browser shows the reload error. Command-line overrides continue to apply after each save.

The server uses tmux for terminal operations and OpenSSH for configured hosts.
It uses the live process registry and Remote Come Troll events for discovery. Claude
status checks can still call the CLI. Remote file reads and event streaming use the same deployed Rust binary. Run `rc-troll setup --remote office --component runtime --apply` to update it. Phone access uses the bundled rc-troll-pipe helper.

## Crates

| Function | Direct crates |
|---|---|
| Web routes, typed requests, asynchronous I/O and shutdown | `axum`, `tokio` |
| Server-sent events and HTTP compression | `async-stream`, `tower-http` |
| HTTP and TLS transport utilities | `hyper`, `hyper-util`, `tokio-rustls` |
| Certificates, randomness, hashing and comparisons | `rcgen`, `rand`, `sha2`, `subtle` |
| Pairing codes, binary images and URL-safe tokens | `qrcode`, `base64` |
| Configuration, command-line options and path expansion | `toml`, `clap`, `shellexpand` |
| Session records, transcript JSON and timestamps | `serde`, `serde_json`, `time`, `regex` |
| Embedded web client and static content types | `rust-embed`, `mime_guess` |
| Unix file descriptors, ownership and permissions | `rustix`, `libc` |

`Cargo.lock` records the exact builds. Run `cargo tree --locked --depth 1` to list direct versions.

## Historical comparison with the previous Python server

One run on an M1 Pro with the same configuration and selected remote session.
Each server started as a fresh process on a separate loopback port. Each phase
lasted 24 seconds. The client consumed the same server-sent event stream as the
phone. Remote access was disabled for this measurement.

| Workload | Python CPU | Rust CPU | Python memory | Rust memory | Python commands | Rust commands |
|---|---:|---:|---:|---:|---:|---:|
| No clients | 0.09% | 0.00% | 25.7 MiB | 2.3 MiB | 0 | 0 |
| One client watching sessions | 2.17% | 0.29% | 74.5 MiB | 5.6 MiB | 27 | 17 |
| One client reading a remote transcript | 2.14% | 0.27% | 78.8 MiB | 10.7 MiB | 58 | 50 |

CPU measures the server process as a percentage of one core. Memory is the
median macOS physical footprint, sampled every second. Commands count launches
of `ssh`, `tmux`, `ps` and `claude` found through the test PATH. Child process
CPU, physical phone power use and cellular network costs were outside this measurement.
