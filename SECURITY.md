# Security and privacy

Brave Agent controls a real browser. A connected client can read private pages, fill fields, click buttons and submit forms under the signed-in account. Review `install --dry-run` before adding clients. Use [manual registration](docs/setup.md#connect-one-client) for a narrower setup.

## What stays local

- The MCP transport uses standard input and output. The optional user service uses a private Unix socket and verifies the peer’s user ID. It creates no TCP listener.
- The bridge checks that a local Brave process owns the loopback listener, rejects redirects during discovery and checks the advertised browser WebSocket address.
- The service holds no browser profile copy or persistent page history. It does not log requests, page text, form data or screenshots. The installer stores its change record with user-only permissions.
- Tool discovery and status checks leave a closed browser closed. Tools for ordinary browsing do not offer arbitrary script execution, cookie export or direct filesystem navigation.

## Where data can travel

Tool results go to the requesting client. That client may log them or send them to a remote model. A site receives anything you submit to it. A local bridge cannot control those systems’ retention policies.

Tab summaries omit URL queries and fragments. Text snapshots hide editable field values. Page titles, paths, ordinary page content and screenshots can still reveal private information. CLI arguments can appear in shell history or process listings. Avoid entering credentials through the CLI.

The existing browser debugging port is a separate access path. Other local processes that can reach it may be able to control the browser independently of the bridge. Keep it on loopback, avoid forwarding it and use a separate browser profile for untrusted work. See the [Chromium team’s discussion of remote debugging risks](https://developer.chrome.com/blog/remote-debugging-port).

Treat page content as untrusted input. Keep client approval controls in place and check the result of a sensitive action before retrying it. The service serializes individual input actions. Multiple clients can still change the same tab between calls.

## Reporting a problem

Use GitHub’s private vulnerability reporting option if available. Reproduce issues with a disposable profile and a local page. Keep cookies, account identifiers, tokens, real screenshots, session logs and private URLs out of public reports.
