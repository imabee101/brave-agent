use crate::launch::DESKTOP_ENV;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::{ErrorKind, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tempfile::NamedTempFile;
use toml_edit::DocumentMut;

const SERVER: &str = "brave_browser";
const BIN: &str = ".local/bin/brave-agent";
const STATE: &str = ".local/state/brave-agent/install.json";
const UNIT: &str = "brave-agent.service";
const UNIT_PATH: &str = ".config/systemd/user/brave-agent.service";
const UNIT_TEXT: &str = include_str!("../systemd/brave-agent.service");
const GUIDANCE: &str = include_str!("../routing.md");
const SKILL: &str = include_str!("../skills/brave-browser/SKILL.md");
const LEGACY: &str = "- For anything in the browser, on a website, or in the user's online accounts, use `cdp` on the user's signed-in Brave; the `browser` skill and `cdp help` explain it.";

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Install,
    InstallWithSystemNode,
    Doctor,
    Uninstall,
}

#[derive(Default, Serialize, Deserialize)]
struct State {
    binary: String,
    files: BTreeMap<PathBuf, Change>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Change {
    created: bool,
    inserted: String,
    replaced: String,
}

struct Pending {
    path: PathBuf,
    original: Option<Vec<u8>>,
    next: Option<Vec<u8>>,
    mode: u32,
}

fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("Read {}", path.display())),
    }
}

fn store(path: &Path, data: Option<&[u8]>, mode: u32) -> Result<()> {
    if let Some(data) = data {
        let parent = path.parent().context("Missing parent directory")?;
        fs::create_dir_all(parent)?;
        let mut tmp = NamedTempFile::new_in(parent)?;
        tmp.write_all(data)?;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(mode))?;
        tmp.as_file().sync_all()?;
        tmp.persist(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

fn commit(writes: &[Pending]) -> Result<()> {
    for (i, item) in writes.iter().enumerate() {
        let perform = || -> Result<()> {
            ensure!(
                read(&item.path)? == item.original,
                "File changed during setup"
            );
            store(&item.path, item.next.as_deref(), item.mode)
        };
        if let Err(e) = perform() {
            rollback(&writes[..i])?;
            return Err(e).with_context(|| format!("Update {}", item.path.display()));
        }
    }
    Ok(())
}

fn rollback(writes: &[Pending]) -> Result<()> {
    for previous in writes.iter().rev() {
        if read(&previous.path)? == previous.next {
            store(&previous.path, previous.original.as_deref(), previous.mode)?;
        }
    }
    Ok(())
}

fn systemctl(args: &[&str]) -> Result<()> {
    let output = Command::new("/usr/bin/systemctl")
        .args(["--user", "--no-pager", "--quiet"])
        .args(args)
        .output()?;
    ensure!(
        output.status.success(),
        "systemctl --user {} failed. {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

fn check_service() -> Result<()> {
    systemctl(&["is-enabled", UNIT])?;
    systemctl(&["is-active", UNIT])?;
    let path = crate::service::socket(crate::cdp::DEFAULT_PORT)?;
    for _ in 0..40 {
        if std::os::unix::net::UnixStream::connect(&path).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(75));
    }
    bail!("Brave Agent did not create its private service socket")
}

fn enable_service(restart: bool) -> Result<()> {
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", UNIT])?;
    systemctl(&[if restart { "restart" } else { "start" }, UNIT])?;
    check_service()
}

fn commit_service(writes: &[Pending], uninstall: bool, managed: bool) -> Result<()> {
    if uninstall {
        systemctl(&["disable", "--now", UNIT])?;
    }
    if let Err(error) = commit(writes) {
        if uninstall {
            let _ = enable_service(false);
        }
        return Err(error);
    }
    let result = if uninstall {
        systemctl(&["daemon-reload"])
    } else {
        enable_service(
            managed
                && writes
                    .iter()
                    .any(|w| w.path.ends_with(BIN) || w.path.ends_with(UNIT_PATH)),
        )
    };
    if let Err(error) = result {
        if !managed {
            let _ = systemctl(&["disable", "--now", UNIT]);
        }
        rollback(writes)?;
        if managed {
            let _ = enable_service(true);
        } else {
            let _ = systemctl(&["daemon-reload"]);
        }
        return Err(error).context("Apply the systemd user service. Restored earlier files");
    }
    Ok(())
}

fn digest(bytes: &[u8]) -> String {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use sha2::{Digest, Sha256};
    STANDARD.encode(Sha256::digest(bytes))
}

struct Patch {
    at: usize,
    before: String,
    after: String,
}

impl Patch {
    fn insert(at: usize, after: String) -> Self {
        Self {
            at,
            before: String::new(),
            after,
        }
    }

    fn apply(self, old: &str, created: bool) -> Result<(String, Change)> {
        ensure!(
            old[self.at..].starts_with(&self.before),
            "Unexpected file contents"
        );
        let mut data = old.to_owned();
        data.replace_range(self.at..self.at + self.before.len(), &self.after);
        Ok((
            data,
            Change {
                created,
                inserted: self.after,
                replaced: self.before,
            },
        ))
    }
}

fn append(old: &str, new: &str) -> Patch {
    let separator = if old.is_empty() || old.ends_with("\n\n") {
        ""
    } else if old.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    };
    Patch::insert(old.len(), format!("{separator}{new}\n"))
}

fn rule(old: &str) -> Result<Option<Patch>> {
    if old.contains(GUIDANCE.trim()) {
        return Ok(None);
    }
    if let Some(at) = old.find(LEGACY) {
        return Ok(Some(Patch {
            at,
            before: LEGACY.into(),
            after: format!("- {}", GUIDANCE.trim()),
        }));
    }
    ensure!(
        !old.contains("## Local Brave browser"),
        "Different Brave guidance already exists"
    );
    Ok(Some(append(
        old,
        &format!("## Local Brave browser\n\n{}", GUIDANCE.trim()),
    )))
}

fn toml_server(old: &str, bin: &str, codex_build: Option<&str>) -> Result<Option<Patch>> {
    let doc = old
        .parse::<DocumentMut>()
        .map_err(|_| anyhow::anyhow!("Invalid TOML"))?;
    if let Some(entry) = doc.get("mcp_servers").and_then(|x| x.get(SERVER)) {
        ensure!(
            entry.get("command").and_then(|x| x.as_str()) == Some(bin)
                && entry.get("args").and_then(|x| x.as_array()).is_some_and(
                    |a| a.len() == 1 && a.get(0).and_then(|v| v.as_str()) == Some("mcp")
                )
                && entry.get("enabled").and_then(|x| x.as_bool()) != Some(false),
            "A different or disabled brave_browser entry already exists"
        );
        return Ok(None);
    }
    let mut block = format!(
        "[mcp_servers.{SERVER}]\ncommand = {}\nargs = [\"mcp\"]\nenabled = true",
        toml_edit::Value::from(bin)
    );
    if let Some(build) = codex_build {
        block.push_str("\nenv_vars = ");
        block.push_str(&serde_json::to_string(DESKTOP_ENV)?);
        block.push_str(&format!(
            "\nenv = {{ BRAVE_AGENT_BUILD = {} }}",
            toml_edit::Value::from(build)
        ));
    }
    let patch = append(old, &block);
    ensure!(
        format!("{old}{}", patch.after)
            .parse::<DocumentMut>()
            .is_ok(),
        "Cannot safely add TOML entry"
    );
    Ok(Some(patch))
}

fn json_server(old: &str, parent: &str, server: Value) -> Result<Option<Patch>> {
    if old.trim().is_empty() {
        let block = serde_json::to_string_pretty(&json!({(parent):{(SERVER):server}}))?;
        return Ok(Some(Patch::insert(old.len(), format!("{block}\n"))));
    }
    let root: BTreeMap<String, &RawValue> = serde_json::from_str(old)?;
    let (container, key, entry, indent) = if let Some(raw) = root.get(parent) {
        (raw.get(), SERVER, server, "    ")
    } else {
        (old.trim(), parent, json!({(SERVER):server}), "  ")
    };
    let map: BTreeMap<String, &RawValue> = serde_json::from_str(container)?;
    if let Some(found) = map.get(key) {
        let existing: Value = serde_json::from_str(found.get())?;
        ensure!(
            entry
                .as_object()
                .unwrap()
                .iter()
                .all(|(k, v)| &existing[k] == v)
                && existing["disabled"] != true
                && existing["enabled"] != false,
            "A different or disabled brave_browser entry already exists"
        );
        return Ok(None);
    }
    let at = container.as_ptr() as usize - old.as_ptr() as usize + 1;
    let entry = serde_json::to_string_pretty(&entry)?.replace('\n', &format!("\n{indent}"));
    let suffix = if map.is_empty() {
        format!("\n{}", &indent[2..])
    } else {
        ",".into()
    };
    let patch = Patch::insert(at, format!("\n{indent}\"{key}\": {entry}{suffix}"));
    let next = format!("{}{}{}", &old[..at], patch.after, &old[at..]);
    serde_json::from_str::<Value>(&next)?;
    Ok(Some(patch))
}

fn dsh_server(old: &str, bin: &str) -> Result<Option<Patch>> {
    let block = format!(
        "- insert:\n    - id: mcp-brave-browser\n      name: '@deepseek-ai/dsh-mcp-client'\n      config:\n        serverName: {SERVER}\n        transport: stdio\n        command: {}\n        args: [mcp]",
        serde_json::to_string(bin)?
    );
    if old.contains(&block) {
        return Ok(None);
    }
    ensure!(
        !old.contains("mcp-brave-browser") && !old.contains(SERVER),
        "Different Brave configuration in DeepSeek"
    );
    if old.trim_end().ends_with("[]")
        && old
            .lines()
            .all(|l| l.trim().is_empty() || l.trim_start().starts_with('#') || l.trim() == "[]")
    {
        return Ok(Some(Patch {
            at: old.rfind("[]").unwrap(),
            before: "[]".into(),
            after: block,
        }));
    }
    ensure!(
        old.trim().is_empty()
            || old
                .lines()
                .find(|l| !l.trim_start().starts_with('#') && !l.trim().is_empty())
                .is_some_and(|l| l.starts_with("- ")),
        "Unsupported DeepSeek patch format"
    );
    Ok(Some(append(old, &block)))
}

fn dsh_runtime(old: &str) -> Result<Option<Patch>> {
    let previous = "/opt/homebrew/bin:$HOME/.local/bin:$PATH";
    let preferred = "/opt/homebrew/bin:$HOME/.local/bin:/usr/bin:$PATH";
    ensure!(
        old.contains("@deepseek-ai/dsh"),
        "Unrecognized DeepSeek launcher"
    );
    if old.contains(preferred) {
        return Ok(None);
    }
    ensure!(
        old.matches(previous).count() == 1,
        "DeepSeek has a custom PATH. Preserved its settings."
    );
    Ok(Some(Patch {
        at: old.find(previous).unwrap(),
        before: previous.into(),
        after: preferred.into(),
    }))
}

struct Setup {
    home: PathBuf,
    writes: Vec<Pending>,
    state: State,
    seen: BTreeSet<PathBuf>,
}

impl Setup {
    fn unit(&mut self, uninstall: bool) -> Result<()> {
        let rel = Path::new(UNIT_PATH);
        let path = self.path(rel)?;
        ensure!(
            path == self.home.join(rel),
            "Refusing to replace a linked user service"
        );
        let original = read(&path)?;
        if let Some(data) = &original {
            ensure!(
                self.state
                    .files
                    .get(rel)
                    .is_some_and(|entry| entry.created && entry.inserted.as_bytes() == data),
                "Existing Brave Agent service is unmanaged or has local edits"
            );
        }
        if !uninstall {
            self.state.files.insert(
                rel.to_owned(),
                Change {
                    created: true,
                    inserted: UNIT_TEXT.into(),
                    replaced: String::new(),
                },
            );
            self.stage(path, original, Some(UNIT_TEXT.as_bytes().to_vec()), 0o600)?;
        }
        Ok(())
    }

    fn path(&self, rel: &Path) -> Result<PathBuf> {
        let path = self.home.join(rel);
        let mut existing = path.as_path();
        while !existing.try_exists()? {
            ensure!(
                !existing.is_symlink(),
                "Dangling link at {}",
                existing.display()
            );
            existing = existing.parent().context("Invalid path")?;
        }
        let target = if path == existing {
            existing.canonicalize()?
        } else {
            existing.canonicalize()?.join(path.strip_prefix(existing)?)
        };
        ensure!(
            target.starts_with(&self.home)
                && !target
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir)),
            "Target outside home"
        );
        Ok(target)
    }

    fn stage(
        &mut self,
        path: PathBuf,
        original: Option<Vec<u8>>,
        next: Option<Vec<u8>>,
        default_mode: u32,
    ) -> Result<()> {
        if original != next {
            let mode = if original.is_some() {
                fs::metadata(&path)?.permissions().mode() & 0o777
            } else {
                default_mode
            };
            self.writes.push(Pending {
                path,
                original,
                next,
                mode,
            });
        }
        Ok(())
    }

    fn edit(&mut self, rel: &str, patch: impl FnOnce(&str) -> Result<Option<Patch>>) -> Result<()> {
        let path = self.path(Path::new(rel))?;
        if !self.seen.insert(path.clone()) {
            return Ok(());
        }
        let before = read(&path)?;
        let old = std::str::from_utf8(before.as_deref().unwrap_or_default())?;
        let key = path.strip_prefix(&self.home)?.to_owned();
        let previous = self.state.files.get(&key);
        let managed =
            previous.filter(|c| !c.inserted.is_empty() && old.matches(&c.inserted).count() == 1);
        let mut rest = "";
        let base;
        let old = if let Some(entry) = managed
            && rel == ".codex/config.toml"
            && entry.replaced.is_empty()
            && let Some((prefix, suffix)) = old.split_once(&entry.inserted)
            && (suffix.trim().is_empty() || suffix.trim_start().starts_with('['))
        {
            rest = suffix;
            prefix
        } else if let Some(entry) = managed
            && ((path.extension().is_some_and(|ext| ext == "md")
                && !entry.inserted.contains(GUIDANCE.trim()))
                || (rel == ".config/muse/settings.json"
                    && !entry.inserted.contains("${DISPLAY:-}")))
        {
            base = old.replacen(&entry.inserted, &entry.replaced, 1);
            &base
        } else {
            old
        };
        let Some(edit) = patch(old).with_context(|| format!("Configure {}", path.display()))?
        else {
            return Ok(());
        };
        let created = before.is_none() || previous.is_some_and(|entry| entry.created);
        let (mut new, record) = edit.apply(old, created)?;
        if !rest.is_empty() {
            new.push_str(rest);
            ensure!(
                new.parse::<DocumentMut>().is_ok(),
                "Cannot update the managed Codex entry safely"
            );
        }
        self.state.files.insert(key, record);
        self.stage(path, before, Some(new.into_bytes()), 0o600)
    }

    fn clients(&mut self) -> Result<Vec<&'static str>> {
        let bin = self.home.join(BIN);
        let bin = bin.to_str().context("Expected a UTF-8 home path")?;
        let build = self.state.binary.chars().take(16).collect::<String>();
        let mut clients = Vec::new();
        for (name, dir) in [
            ("Codex", ".codex"),
            ("Grok", ".grok"),
            ("Cortex", ".cortex"),
            ("Aether", ".aether"),
        ] {
            if self.home.join(dir).is_dir() {
                self.edit(&format!("{dir}/config.toml"), |s| {
                    toml_server(s, bin, (dir == ".codex").then_some(&build))
                })?;
                self.edit(&format!("{dir}/AGENTS.md"), rule)?;
                clients.push(name);
            }
        }
        let standard = json!({"command":bin,"args":["mcp"]});
        let stdio = json!({"command":bin,"args":["mcp"],"type":"stdio"});
        let desktop: BTreeMap<_, _> = DESKTOP_ENV
            .iter()
            .map(|key| (*key, format!("${{{key}:-}}")))
            .collect();
        for (name, dir, file, prompt, parent, value) in [
            (
                "Muse",
                ".config/muse",
                ".config/muse/settings.json",
                ".config/muse/AGENTS.md",
                "mcpServers",
                json!({"command":bin,"args":["mcp"],"type":"stdio","env":desktop}),
            ),
            (
                "Claude Code",
                ".claude",
                ".claude.json",
                ".claude/CLAUDE.md",
                "mcpServers",
                stdio.clone(),
            ),
            (
                "Claude Desktop",
                ".config/Claude",
                ".config/Claude/claude_desktop_config.json",
                "",
                "mcpServers",
                standard,
            ),
            (
                "Pi",
                ".pi/agent",
                ".pi/agent/mcp.json",
                ".pi/agent/APPEND_SYSTEM.md",
                "mcpServers",
                json!({"command":bin,"args":["mcp"],"description":"Drive the user's running Brave browser and signed-in web tabs.","exposure":"direct"}),
            ),
            (
                "OpenCode",
                ".config/opencode",
                ".config/opencode/opencode.json",
                ".config/opencode/AGENTS.md",
                "mcp",
                json!({"type":"local","command":[bin,"mcp"],"enabled":true}),
            ),
            (
                "Antigravity",
                ".gemini/config",
                ".gemini/config/mcp_config.json",
                ".gemini/config/GEMINI.md",
                "mcpServers",
                json!({"command":bin,"args":["mcp"],"disabled":false}),
            ),
            (
                "Copilot",
                ".copilot",
                ".copilot/mcp-config.json",
                ".copilot/copilot-instructions.md",
                "mcpServers",
                json!({"type":"local","command":bin,"args":["mcp"],"tools":["*"]}),
            ),
            (
                "Code OSS",
                ".config/Code - OSS/User",
                ".config/Code - OSS/User/mcp.json",
                "",
                "servers",
                stdio.clone(),
            ),
            (
                "VS Code",
                ".config/Code/User",
                ".config/Code/User/mcp.json",
                "",
                "servers",
                stdio.clone(),
            ),
            (
                "Cursor",
                ".cursor",
                ".cursor/mcp.json",
                "",
                "mcpServers",
                stdio.clone(),
            ),
            (
                "Gemini CLI",
                ".gemini/settings.json",
                ".gemini/settings.json",
                ".gemini/GEMINI.md",
                "mcpServers",
                json!({"command":bin,"args":["mcp"]}),
            ),
        ] {
            if !self.home.join(dir).exists() {
                continue;
            }
            self.edit(file, |s| json_server(s, parent, value))?;
            if !prompt.is_empty() {
                self.edit(prompt, rule)?;
            }
            clients.push(name);
        }
        if self.home.join(".dsh/profiles/web").is_dir() {
            self.edit(".dsh/profiles/web/cordis.patch.yml", |s| dsh_server(s, bin))?;
            self.edit(".dsh/AGENTS.md", rule)?;
            clients.push("DeepSeek Harness");
        }
        if self
            .home
            .join(".config/opencode/prompts/local.md")
            .is_file()
        {
            self.edit(".config/opencode/prompts/local.md", |s| {
                if s.contains(LEGACY) {
                    rule(s)
                } else {
                    Ok(None)
                }
            })?;
        }
        if self.home.join(".config/agents").is_dir() {
            self.edit(".config/agents/AGENTS.md", rule)?;
        }
        self.edit(".agents/skills/brave-browser/SKILL.md", |s| {
            if s == SKILL {
                return Ok(None);
            }
            ensure!(
                s.is_empty(),
                "A different shared brave-browser skill exists"
            );
            Ok(Some(Patch::insert(0, SKILL.to_owned())))
        })?;
        Ok(clients)
    }
}

fn remove_entry(data: &str, entry: &Change, bin: &Path, path: &Path) -> Result<String> {
    let extension = path.extension().and_then(|s| s.to_str());
    if data.matches(&entry.inserted).count() == 1 {
        let edited = data.replacen(&entry.inserted, &entry.replaced, 1);
        if edited.trim().is_empty()
            || match extension {
                Some("json") => serde_json::from_str::<Value>(&edited).is_ok(),
                Some("toml") => edited.parse::<DocumentMut>().is_ok(),
                _ => true,
            }
        {
            return Ok(edited);
        }
    }
    if extension == Some("json") {
        let mut doc: Value = serde_json::from_str(data)?;
        for key in ["mcpServers", "mcp", "servers"] {
            let Some(table) = doc.get_mut(key).and_then(Value::as_object_mut) else {
                continue;
            };
            let Some(server) = table.get(SERVER) else {
                continue;
            };
            ensure!(
                server["command"] == json!(bin) || server["command"] == json!([bin, "mcp"]),
                "Server command has changed"
            );
            table.shift_remove(SERVER);
            return Ok(serde_json::to_string_pretty(&doc)? + "\n");
        }
        return Ok(data.to_owned());
    }
    if extension == Some("toml") {
        let mut doc = data
            .parse::<DocumentMut>()
            .map_err(|_| anyhow::anyhow!("Invalid TOML"))?;
        if let Some(servers) = doc
            .get_mut("mcp_servers")
            .and_then(|x| x.as_table_like_mut())
            && let Some(server) = servers.get(SERVER)
        {
            ensure!(
                server.get("command").and_then(|x| x.as_str()) == bin.to_str(),
                "Server command has changed"
            );
            servers.remove(SERVER);
        }
        return Ok(doc.to_string());
    }
    if data.contains(SERVER) || data.contains("brave-browser") {
        bail!("Managed text changed. Preserved the edits.")
    }
    Ok(data.to_owned())
}

impl Setup {
    fn remove(&mut self, bin: &Path) -> Result<()> {
        for (rel, entry) in std::mem::take(&mut self.state.files) {
            let path = self.path(&rel)?;
            let Some(original) = read(&path)? else {
                continue;
            };
            let text = std::str::from_utf8(&original)?;
            let clean = remove_entry(text, &entry, bin, &path)
                .with_context(|| format!("Remove entry in {}", path.display()))?;
            let next = if entry.created && clean.trim().is_empty() {
                None
            } else {
                Some(clean.into_bytes())
            };
            self.stage(path, Some(original), next, 0o600)?;
        }
        Ok(())
    }
}

pub fn run(mode: Mode, dry_run: bool, service: bool) -> Result<()> {
    let home = PathBuf::from(env::var_os("HOME").context("HOME is unset")?).canonicalize()?;
    let exe = env::current_exe()?;
    apply(home, &exe, mode, dry_run, service)
}

fn apply(home: PathBuf, exe: &Path, mode: Mode, dry_run: bool, service: bool) -> Result<()> {
    let mut setup = Setup {
        home,
        state: State::default(),
        writes: Vec::new(),
        seen: BTreeSet::new(),
    };
    let manifest = setup.path(Path::new(STATE))?;
    let state = read(&manifest)?;
    if let Some(bytes) = &state {
        setup.state = serde_json::from_slice(bytes).context("Read Brave installation record")?;
    }
    let bin = setup.path(Path::new(BIN))?;
    ensure!(
        bin == setup.home.join(BIN),
        "Refusing to replace a linked executable"
    );
    let installed = read(&bin)?;
    if let Some(bytes) = &installed {
        ensure!(
            setup.state.binary == digest(bytes),
            "Existing brave-agent binary is not managed by this installer"
        );
    }
    let managed = setup.state.files.contains_key(Path::new(UNIT_PATH));
    let with_service = service || managed;
    if with_service {
        setup.unit(mode == Mode::Uninstall)?;
    }
    if mode == Mode::Uninstall {
        setup.remove(&bin)?;
        setup.stage(manifest, state, None, 0o600)?;
        setup.stage(bin, installed, None, 0o700)?;
    } else {
        let program = fs::read(exe)?;
        setup.state.binary = digest(&program);
        setup.stage(bin, installed, Some(program), 0o700)?;
        let clients = setup.clients()?;
        if mode == Mode::InstallWithSystemNode {
            let launcher = ".config/agents/dsh";
            ensure!(
                clients.contains(&"DeepSeek Harness")
                    && setup.path(Path::new(".local/bin/dsh"))? == setup.home.join(launcher)
                    && Path::new("/usr/bin/node").is_file()
                    && Path::new("/usr/bin/npx").is_file(),
                "This option requires the local DeepSeek launcher and system Node installation"
            );
            setup.edit(launcher, dsh_runtime)?;
        }
        println!(
            "{} local client configurations — {}",
            clients.len(),
            clients.join(", ")
        );
        let data = serde_json::to_vec_pretty(&setup.state)?;
        setup.stage(manifest, state, Some(data), 0o600)?;
    }
    for write in &setup.writes {
        println!(
            "{} {}",
            if write.next.is_none() {
                "Remove"
            } else if write.original.is_some() {
                "Update"
            } else {
                "Create"
            },
            write.path.display()
        );
    }
    if mode == Mode::Doctor {
        ensure!(
            setup.writes.is_empty(),
            "Setup is incomplete. Run brave-agent install to repair it."
        );
        println!("Browser tools and startup instructions are installed.");
        if with_service {
            check_service()?;
            println!("The private user service is enabled and active.");
        }
    } else if with_service && dry_run {
        if mode == Mode::Uninstall {
            println!("Stop and disable {UNIT}.");
        } else {
            println!("Ensure {UNIT} is enabled and running.");
        }
        println!("Preview only. No files changed.");
    } else if with_service {
        commit_service(&setup.writes, mode == Mode::Uninstall, managed)?;
        println!(
            "Applied {} file changes. User service {}.",
            setup.writes.len(),
            if mode == Mode::Uninstall {
                "removed"
            } else {
                "enabled and active"
            }
        );
    } else if setup.writes.is_empty() {
        println!("No changes needed.");
    } else if dry_run {
        println!("Preview only. No files changed.");
    } else {
        commit(&setup.writes)?;
        println!("Applied {} file changes.", setup.writes.len());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn seed(home: &Path, path: &str, contents: &str) {
        let target = home.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, contents).unwrap();
    }

    #[test]
    fn preserves_links_and_user_edits_and_is_reversible() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().canonicalize()?;
        let binary = home.join("fixture");
        fs::write(&binary, "binary")?;
        let config = "[model]\nname = 'mine'\n";
        seed(&home, ".codex/config.toml", config);
        seed(&home, ".codex/AGENTS.md", "Custom guidance\n");
        seed(&home, ".config/agents/AGENTS.md", "");
        fs::create_dir_all(home.join(".config/opencode"))?;
        symlink(
            home.join(".config/agents/AGENTS.md"),
            home.join(".config/opencode/AGENTS.md"),
        )?;
        let original = r#"{ "mcp": {"brave": {"type":"local","command":["search"]}}, "a":1.00 }"#;
        seed(&home, ".config/opencode/opencode.json", original);
        seed(&home, ".config/opencode/prompts/local.md", LEGACY);
        seed(&home, ".pi/agent/mcp.json", "");
        seed(&home, ".dsh/profiles/web/cordis.patch.yml", "[]\n");
        seed(
            &home,
            ".config/muse/settings.json",
            "{\"schema_version\":1}",
        );
        let setup = |mode| apply(home.clone(), &binary, mode, false, false);
        setup(Mode::Install)?;
        setup(Mode::Doctor)?;
        setup(Mode::Install)?;
        let codex = fs::read_to_string(home.join(".codex/config.toml"))?;
        assert!(codex.contains(&serde_json::to_string(DESKTOP_ENV)?));
        assert!(codex.contains(&digest(b"binary")[..16]));
        let muse: Value =
            serde_json::from_slice(&fs::read(home.join(".config/muse/settings.json"))?)?;
        assert_eq!(muse["mcpServers"][SERVER]["env"]["DISPLAY"], "${DISPLAY:-}");
        assert!(muse["mcpServers"][SERVER].get("env_vars").is_none());
        let client = home.join(".config/opencode/opencode.json");
        let live: Value = serde_json::from_slice(&fs::read(&client)?)?;
        assert_eq!(live["mcp"]["brave"]["command"][0], "search");
        assert_eq!(live["mcp"][SERVER]["command"][0], json!(home.join(BIN)));
        let prompt = home.join(".config/opencode/AGENTS.md");
        assert!(prompt.is_symlink());
        assert_eq!(
            fs::read_to_string(&prompt)?
                .matches(GUIDANCE.trim())
                .count(),
            1
        );
        seed(
            &home,
            ".codex/config.toml",
            &(fs::read_to_string(home.join(".codex/config.toml"))?
                + "\n[unrelated]\nvalue = true\n"),
        );
        fs::write(&binary, "upgraded")?;
        setup(Mode::Install)?;
        setup(Mode::Doctor)?;
        let upgraded = fs::read_to_string(home.join(".codex/config.toml"))?;
        assert!(upgraded.contains(&digest(b"upgraded")[..16]));
        assert!(upgraded.ends_with("[unrelated]\nvalue = true\n"));
        setup(Mode::Uninstall)?;
        assert!(prompt.is_symlink());
        assert_eq!(fs::read_to_string(prompt)?, "");
        assert_eq!(fs::read_to_string(client)?, original);
        assert_eq!(
            fs::read_to_string(home.join(".config/opencode/prompts/local.md"))?,
            LEGACY
        );
        assert_eq!(
            fs::read_to_string(home.join(".codex/config.toml"))?,
            format!("{config}\n[unrelated]\nvalue = true\n")
        );
        assert!(!home.join(BIN).exists());
        Ok(())
    }

    #[test]
    fn updates_owned_instructions_and_preserves_user_edits() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().canonicalize()?;
        let binary = home.join("fixture");
        fs::write(&binary, "binary")?;
        let skill = ".agents/skills/brave-browser/SKILL.md";
        let prompt = ".codex/AGENTS.md";
        seed(&home, prompt, "Before\n");
        let setup = |mode| apply(home.clone(), &binary, mode, false, false);
        setup(Mode::Install)?;
        let mut state: State = serde_json::from_slice(&fs::read(home.join(STATE))?)?;
        let config = ".codex/config.toml";
        let previous = state.files.get_mut(Path::new(config)).unwrap();
        previous.inserted = previous.inserted.replace(
            &format!("env_vars = {}\n", serde_json::to_string(DESKTOP_ENV)?),
            "",
        );
        seed(&home, config, &previous.inserted);
        for (file, contents, preceding) in [
            (skill, "Previous skill", ""),
            (prompt, "Previous instructions\n", "Before\nAfter\n"),
        ] {
            state.files.get_mut(Path::new(file)).unwrap().inserted = contents.to_owned();
            seed(&home, file, &format!("{preceding}{contents}"));
        }
        fs::write(home.join(STATE), serde_json::to_vec_pretty(&state)?)?;
        setup(Mode::Install)?;
        setup(Mode::Doctor)?;
        assert!(
            fs::read_to_string(home.join(config))?.contains(&serde_json::to_string(DESKTOP_ENV)?)
        );
        assert_eq!(fs::read_to_string(home.join(skill))?, SKILL);
        assert!(fs::read_to_string(home.join(prompt))?.contains(GUIDANCE.trim()));
        seed(&home, skill, "User's replacement");
        assert!(setup(Mode::Install).is_err());
        assert_eq!(fs::read_to_string(home.join(skill))?, "User's replacement");
        seed(&home, skill, SKILL);
        setup(Mode::Uninstall)?;
        assert!(!home.join(skill).exists());
        assert!(!home.join(config).exists());
        assert_eq!(fs::read_to_string(home.join(prompt))?, "Before\nAfter\n");
        Ok(())
    }

    #[test]
    fn deepseek_runtime_is_scoped_and_reversible() -> Result<()> {
        let value = "@deepseek-ai/dsh\n/opt/homebrew/bin:$HOME/.local/bin:$PATH";
        let (new, change) = dsh_runtime(value)?.unwrap().apply(value, false)?;
        assert!(new.contains(":/usr/bin:$PATH"));
        assert!(dsh_runtime(&new)?.is_none());
        assert!(dsh_runtime("@deepseek-ai/dsh\ncustom").is_err());
        assert_eq!(
            remove_entry(&new, &change, Path::new("ignored"), Path::new("dsh"))?,
            value
        );
        Ok(())
    }

    #[test]
    fn user_service_preview_and_edits_are_safe() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().canonicalize()?;
        let exe = home.join("fixture");
        fs::write(&exe, "binary")?;
        apply(home.clone(), &exe, Mode::Install, true, true)?;
        assert!(!home.join(UNIT_PATH).exists());
        assert!(!home.join(BIN).exists());
        seed(&home, UNIT_PATH, "another service");
        assert!(apply(home.clone(), &exe, Mode::Install, true, true).is_err());
        assert_eq!(fs::read_to_string(home.join(UNIT_PATH))?, "another service");
        Ok(())
    }

    #[test]
    fn commit_rolls_back_if_a_later_file_changed() -> Result<()> {
        let home = tempfile::tempdir()?;
        let first = home.path().join("first");
        let second = home.path().join("second");
        fs::write(&first, "before")?;
        fs::write(&second, "user edit")?;
        let writes = [first.clone(), second.clone()].map(|path| Pending {
            path,
            original: Some(b"before".to_vec()),
            next: Some(b"after".to_vec()),
            mode: 0o600,
        });
        assert!(commit(&writes).is_err());
        assert_eq!(fs::read(first)?, b"before");
        assert_eq!(fs::read(second)?, b"user edit");
        Ok(())
    }

    #[test]
    fn conflicts_leave_files_untouched() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().canonicalize()?;
        let binary = home.join("fixture");
        fs::write(&binary, "binary")?;
        seed(
            &home,
            ".grok/config.toml",
            "[mcp_servers.brave_browser]\ncommand = 'mine'\n",
        );
        assert!(apply(home.clone(), &binary, Mode::Install, false, false).is_err());
        assert!(!home.join(BIN).exists());
        assert!(!home.join(STATE).exists());
        Ok(())
    }
}
