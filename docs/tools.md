# Tool reference

[Home](../README.md) · [Setup](setup.md) · [Privacy](../SECURITY.md)

The MCP server is named `brave_browser`. Each tool has a CLI command with the same name. Run `brave-agent COMMAND --help` for positional arguments and options.

## Find a tab

| Tool | Example |
| --- | --- |
| `status` | `brave-agent status` |
| `tabs` | `brave-agent tabs example.org` |
| `open` | `brave-agent open https://example.org/ --foreground` |
| `snapshot` | `brave-agent snapshot active --controls` |

Use `active` or `current` for the current web page. If more than one window or duplicate pages make that ambiguous, filter `tabs` by site or title and reuse the returned ID. New tabs normally open in the background. The first new tab when launching a closed browser comes to the foreground.

Snapshots follow the page’s accessibility tree. Use a text filter such as `snapshot TAB search` or the reported `--offset` to continue reading a long page. A control reference belongs to the loaded document. After navigation, get a fresh snapshot.

## Interact

Replace `TAB` and `@REF` in the examples with actual identifiers. Unique accessible labels work for controls too.

| Tool | Example | Behavior |
| --- | --- | --- |
| `click` | `brave-agent click TAB @REF` | Accepts a label or viewport position such as `210,360`. Optional modes include `hover`, `double` and `right`. |
| `fill` | `brave-agent fill TAB "Search" "open issues"` | Replaces the field. Empty text clears it. Add `--submit` to press Enter. |
| `type` | `brave-agent type TAB " today"` | Inserts at the caret in the focused editor. |
| `press` | `brave-agent press TAB Shift+Tab` | Sends one key or chord. |
| `select` | `brave-agent select TAB Color Green` | Chooses an enabled option by its visible label in a native drop-down. |
| `drag` | `brave-agent drag TAB 80,240 320,240` | Moves between two visible references, labels or positions. |
| `scroll` | `brave-agent scroll TAB down 600` | Scrolls the page. Add `--at 200,300` to target a nested panel. |

Most actions return a new page view. Confirm the expected change before repeating an action. A timeout can happen after a form has already been submitted.

## Verify and manage

| Tool | Example |
| --- | --- |
| `wait` | `brave-agent wait TAB "Changes saved" --timeout-ms 10000` |
| `screenshot` | `brave-agent --out page.png screenshot TAB` |
| `navigate` | `brave-agent navigate TAB back` |
| `focus` | `brave-agent focus TAB` |
| `close` | `brave-agent close TAB` |

`wait` looks for page text or control labels for up to 30 seconds. `screenshot` returns an MCP image or saves a private PNG to a new file. Use the reported viewport dimensions in CSS pixels when targeting a canvas or frame.

`navigate` accepts an HTTP(S) URL, `back`, `forward` or `reload`. Closing requires an exact tab ID. Close only a tab created for the task or one the user explicitly selected.

## Example MCP calls

Each object below is one tool invocation. Use the tab ID returned by the first call for the others.

```json
[
  {"name": "tabs", "arguments": {"filter": "example.org"}},
  {"name": "snapshot", "arguments": {"tab": "5EBD0B4C", "controls": true}},
  {"name": "click", "arguments": {"tab": "5EBD0B4C", "target": "More information"}}
]
```
