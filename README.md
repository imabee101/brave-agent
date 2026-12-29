# ![brave-agent — Your signed-in browser, ready for agents](docs/brave-agent.png)

**Use your own Brave tabs from Codex, Claude Code, Muse, Grok and other MCP clients.** One Rust binary gives agents 16 browser tools and gives you the same controls in a terminal.

> In Brave, find the pull request I have open and summarize the unresolved comments.

> In the browser, fill out this form using my notes. Leave it open for review.

The agent can find a tab by title or site, read its controls, act on them and check the result. New tabs open in the background by default. If Brave is closed, supported Linux installations can reopen the saved profile.

[Quick start](#quick-start) · [Client setup](docs/setup.md) · [Tool reference](docs/tools.md) · [Privacy](SECURITY.md) · [Contributing](CONTRIBUTING.md)

## Quick start

You need Linux, Rust 1.90 or newer, and Brave with its DevTools endpoint on `127.0.0.1:9222`. See [configure Brave](docs/setup.md#configure-brave) if you haven’t enabled it yet.

```sh
git clone https://github.com/imabee101/brave-agent.git
cd brave-agent
cargo build --release --locked
./target/release/brave-agent status
```

> [!IMPORTANT]
> Connected agents can read private pages and take actions in signed-in accounts. Review the install preview and connect only clients you trust. Keep the debugging port on loopback.

Preview the detected clients, then install the executable, client settings, shared skill and persistent user service.

```sh
./target/release/brave-agent install --service --dry-run
./target/release/brave-agent install --service
~/.local/bin/brave-agent doctor
```

Ask your agent to **“summarize the current page in Brave.”** If an existing client caches its tools, [refresh its connection](docs/setup.md#refresh-a-client) once.

Prefer to configure a single client? [Register the stdio server directly](docs/setup.md#connect-one-client). The CLI and MCP tools also work without the systemd service.

## What the agent sees

A snapshot turns the page into text and gives each control a short reference. This example uses a local test form.

```text
Tab 5EBD0B4C  Test form  http://127.0.0.1:33665/begin
@79dd37e3 textbox Code
@3da48af3 combobox Color [collapsed, Red]
@e857ecdd checkbox Ready [unchecked]
@c96bab28 button Verify
```

A client can use a unique label or the exact reference. The CLI uses the same identifiers.

```sh
brave-agent snapshot active --controls
brave-agent fill 5EBD0B4C Code "Native Brave"
brave-agent select 5EBD0B4C Color Green
brave-agent click 5EBD0B4C @e857ecdd
```

Use the IDs from your own snapshot. The bridge rejects ambiguous labels and stale references. For canvases and embedded views, use a screenshot and viewport coordinates.

## One interface, 16 tools

| Task | Tools |
| --- | --- |
| Find and read a page | `status` · `tabs` · `open` · `snapshot` |
| Work with controls | `click` · `fill` · `type` · `press` · `select` |
| Move around | `scroll` · `drag` · `navigate` |
| Check the result | `wait` · `screenshot` |
| Manage tabs | `focus` · `close` |

## How it runs

MCP clients talk to `brave-agent mcp` over stdio. Both MCP and CLI requests use the same private Unix socket when the service is available. The service serializes input actions and connects to Brave over loopback as needed. It adds no TCP listener.

- **At login** the optional systemd user service starts automatically. It also starts at boot on accounts with [lingering enabled](docs/setup.md#keep-the-service-running).
- **While idle** the service waits for requests. Discovering tools or checking status leaves a closed browser closed.
- **On a browser request** the bridge reuses open tabs. It can launch the saved profile on a compatible desktop. The browser stays open when the service restarts.

See [setup and removal](docs/setup.md), [all commands](docs/tools.md) and [access boundaries](SECURITY.md).

## License

[MIT](LICENSE). Independent project, unaffiliated with Brave Software.
