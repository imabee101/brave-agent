# Setup and removal

[Home](../README.md) · [Tool reference](tools.md) · [Privacy](../SECURITY.md)

## Configure Brave

The bridge runs on Linux. It uses the Chrome DevTools Protocol (CDP) and checks the listening socket against Brave’s process in `/proc`. The browser and bridge must run under the same desktop account with access to that process information.

Check the current connection before changing anything.

```sh
./target/release/brave-agent status
```

If this reports a local connection, keep the existing setup. If Brave is closed or has no debugging endpoint, use a Brave launcher that supports these flags.

```text
--remote-debugging-address=127.0.0.1
--remote-debugging-port=9222
```

On Linux packages whose `/usr/bin/brave` launcher reads `$XDG_CONFIG_HOME/brave-flags.conf` (normally `~/.config/brave-flags.conf`), put each flag on its own line. Preserve other flags and avoid duplicate port settings. Save work and quit Brave normally before the next launch if you changed its startup flags. The installer leaves browser settings alone.

A package may use a different launcher or restrict debugging of its default profile. If supported, you can use a dedicated test profile and start it yourself. The bridge can connect to an already running Brave instance on another loopback port with `brave-agent --port 9333 status` or `brave-agent --port 9333 mcp`. Automatic launch uses port 9222 only.

**Keep the debugging port local.** Other processes with access to it can control the browser. See [security considerations](../SECURITY.md).

## Install for detected clients

From a checkout built with `cargo build --release --locked`, run the following as the desktop user.

```sh
./target/release/brave-agent install --service --dry-run
./target/release/brave-agent install --service
~/.local/bin/brave-agent doctor
```

The installer detects user configuration directories and adds a stdio server named `brave_browser`. It installs `~/.local/bin/brave-agent`, the shared skill in `~/.agents/skills/brave-browser/` and startup guidance where supported. It follows existing configuration links within the home directory. A conflicting or disabled server entry stops setup for review.

| Configuration format | Clients |
| --- | --- |
| TOML | Codex, Grok, Cortex, Aether |
| JSON | Muse, Claude Code, Claude Desktop, Pi, OpenCode, Antigravity, Copilot, Code OSS, VS Code, Cursor, Gemini CLI |
| YAML profile patch | DeepSeek Harness web profile |

Detection is based on existing paths. Client versions, workspace trust, approval rules and enterprise policies can affect which tools the model sees. Rerun `brave-agent install` after adding a client. Use the newly built executable to install a newer version.

The optional `--dsh-system-node` switch is only for the DeepSeek launcher linked from `~/.config/agents/dsh` with the recognized PATH setting. It places `/usr/bin` before the inherited path for DeepSeek and its children when they need the system Node installation. The Rust bridge itself has no Node dependency.

## Connect one client

To keep the rest of your agent settings untouched, skip the multi-client installer. Keep the built executable in a stable location and register it as a stdio server. Replace the absolute path in this example. Client formats vary.

```json
{
  "mcpServers": {
    "brave_browser": {
      "command": "/absolute/path/to/brave-agent",
      "args": ["mcp"]
    }
  }
}
```

For Codex, the equivalent entry in `~/.codex/config.toml` is the following.

```toml
[mcp_servers.brave_browser]
command = "/absolute/path/to/brave-agent"
args = ["mcp"]
enabled = true
```

The MCP initialization response includes [the routing instructions](../routing.md). Clients that support agent skills can also load [the shared skill](../skills/brave-browser/SKILL.md).

## Keep the service running

`install --service` enables and starts [the systemd user unit](../systemd/brave-agent.service). It restarts after an unexpected exit. The socket lives at `$XDG_RUNTIME_DIR/brave-agent/control-9222.sock` in a directory accessible only to your user.

```sh
systemctl --user is-enabled brave-agent.service
systemctl --user status brave-agent.service
loginctl show-user "$USER" -p Linger
```

When [user lingering](https://www.freedesktop.org/software/systemd/man/latest/loginctl.html) is enabled, the user manager starts at boot and stays available after logout. The installer preserves that setting. If you want that behavior and your system permits it, use `loginctl enable-linger "$USER"`. This affects all services for that account.

The service can be available before a desktop login. A visible browser still needs a graphical session. Starting the service, listing MCP tools and requesting `status` never launch Brave.

### Reopening a saved profile

When the browser is closed, `open`, `tabs` and requests to inspect or focus the active page can start Brave. Automatic launch requires the `/usr/bin/brave` launcher, a compatible flags file and a saved profile in the standard Linux data directory.

The bridge reads the last profile selection from Brave’s local settings and verifies its `Preferences` file. It accepts `Default` or a numbered profile directory. It declines to guess when the selection is ambiguous. It never copies a profile, removes a profile lock or terminates a running browser. Brave controls session restoration and sign-in expiry.

The service starts Brave separately through the user manager. Restarting the bridge leaves the browser running. Without a service, the CLI starts Brave directly from the desktop environment supplied by its client.

## Refresh a client

New sessions discover the server at startup. A client that is already open may retain its previous tool list.

- For a running local Codex app server, `cargo run --locked --example refresh_codex` requests a configuration refresh and checks the tool list.
- In Claude Code, open `/mcp` and look for `brave_browser`. If disconnected, run `/mcp reconnect brave_browser`. If missing, reopen the conversation with `claude --resume` from the terminal.
- In OpenCode, run `opencode reload` and check `opencode mcp list` after startup.
- In other clients, refresh MCP connections or start a fresh session.

## Remove

```sh
~/.local/bin/brave-agent uninstall --dry-run
~/.local/bin/brave-agent uninstall
```

Removal uses the private record in `~/.local/state/brave-agent/install.json`. It disables the managed service, removes the managed client entries, restores recognized earlier settings and removes the installed binary. It preserves the Brave profile and flags. If you enabled remote debugging solely for this project, remove those flags separately when you finish using it.
