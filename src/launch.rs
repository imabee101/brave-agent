use crate::cdp::{DEFAULT_PORT, listener};
use anyhow::{Context, Result, bail, ensure};
use std::{
    env, fs,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};
use tokio::time::sleep;

pub const DESKTOP_ENV: &[&str] = &[
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "XDG_RUNTIME_DIR",
    "XDG_CONFIG_HOME",
    "XDG_SESSION_TYPE",
    "DBUS_SESSION_BUS_ADDRESS",
    "XDG_CURRENT_DESKTOP",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "XMODIFIERS",
    "LC_CTYPE",
    "XDG_DATA_DIRS",
    "DESKTOP_SESSION",
    "GTK_THEME",
    "TZ",
];

fn config_dir() -> Result<PathBuf> {
    if let Some(dir) = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
    {
        return Ok(dir);
    }
    Ok(PathBuf::from(env::var_os("HOME").context("No home directory")?).join(".config"))
}

fn configured(flags: &str, port: u16) -> bool {
    let wanted = format!("--remote-debugging-port={port}");
    let mut enabled = false;
    for line in flags.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with("--remote-debugging-port") {
            if line != wanted {
                return false;
            }
            enabled = true;
        }
        if line.starts_with("--user-data-dir")
            || line.starts_with("--profile-directory")
            || line.starts_with("--incognito")
            || line.starts_with("--guest")
            || line.starts_with("--tor")
            || line.starts_with("--remote-debugging-address")
                && line != "--remote-debugging-address=127.0.0.1"
        {
            return false;
        }
    }
    enabled
}

fn profile_running(config: &Path) -> bool {
    let lock = config.join("BraveSoftware/Brave-Browser/SingletonLock");
    let Ok(target) = fs::read_link(&lock) else {
        return lock.exists();
    };
    let pid = target
        .to_str()
        .and_then(|s| s.rsplit_once('-'))
        .and_then(|(_, pid)| pid.parse::<u32>().ok());
    pid.is_none_or(|pid| Path::new("/proc").join(pid.to_string()).exists())
}

fn saved_profile(config: &Path) -> Result<String> {
    let root = config.join("BraveSoftware/Brave-Browser");
    let state: serde_json::Value = serde_json::from_slice(
        &fs::read(root.join("Local State"))
            .context("Could not find Brave's saved profile settings")?,
    )?;
    let profile = &state["profile"];
    let known = profile["info_cache"]
        .as_object()
        .context("No saved Brave profiles")?;
    let chosen = profile["last_used"]
        .as_str()
        .filter(|name| !name.is_empty())
        .or_else(|| {
            profile["last_active_profiles"]
                .as_array()
                .and_then(|profiles| {
                    if let [only] = profiles.as_slice() {
                        only.as_str()
                    } else {
                        None
                    }
                })
        })
        .or_else(|| {
            if known.len() == 1 {
                known.keys().next().map(String::as_str)
            } else {
                None
            }
        })
        .context("Multiple saved profiles. Open the intended Brave profile once.")?;
    ensure!(
        known.contains_key(chosen)
            && (chosen == "Default"
                || chosen
                    .strip_prefix("Profile ")
                    .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())))
            && root.join(chosen).join("Preferences").is_file(),
        "No matching saved Brave profile. No new profile was created."
    );
    Ok(chosen.to_owned())
}

fn managed_desktop(config: &Path) -> Command {
    let mut command = Command::new("/usr/bin/systemd-run");
    command
        .args([
            "--user",
            "--collect",
            "--quiet",
            "--service-type=exec",
            "--slice=app.slice",
        ])
        .arg(format!("--setenv=XDG_CONFIG_HOME={}", config.display()))
        .arg("/usr/bin/brave")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

pub async fn for_request(port: u16, managed: bool) -> Result<bool> {
    if port != DEFAULT_PORT || listener(port).is_ok() {
        return Ok(false);
    }
    let config = config_dir()?;
    let command = if managed {
        managed_desktop(&config)
    } else {
        ensure!(
            ["DISPLAY", "WAYLAND_DISPLAY"]
                .iter()
                .any(|k| env::var_os(k).is_some_and(|v| !v.is_empty())),
            "Brave is closed and this client has no desktop display."
        );
        desktop()
    };
    start(&config, port, command, |mut child| {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    })
    .await
}

async fn start(
    config: &Path,
    port: u16,
    mut command: Command,
    spawned: impl FnOnce(Child),
) -> Result<bool> {
    let path = config.join("brave-flags.conf");
    let flags = fs::read_to_string(&path)
        .context("Brave is offline and has no configured desktop control port")?;
    ensure!(
        configured(&flags, port),
        "Brave is offline. Existing desktop flags do not select the local browser connection."
    );
    let lock = fs::File::open(&path)?;
    let launch = lock.try_lock().is_ok() && !profile_running(config) && listener(port).is_err();
    if launch {
        let profile = saved_profile(config)?;
        command.arg(format!("--profile-directory={profile}"));
        spawned(
            command
                .spawn()
                .context("Launch the configured Brave desktop app")?,
        );
    }
    for _ in 0..60 {
        sleep(Duration::from_millis(150)).await;
        if listener(port).is_ok() {
            return Ok(launch);
        }
    }
    bail!(
        "Brave did not become available. Check the graphical login and desktop launcher. No running session was restarted."
    )
}

fn desktop() -> Command {
    let mut command = Command::new("/usr/bin/brave");
    command
        .env_clear()
        .envs(
            DESKTOP_ENV
                .iter()
                .copied()
                .chain(["HOME", "USER", "LOGNAME"])
                .filter_map(|key| {
                    env::var_os(key)
                        .filter(|v| !v.is_empty())
                        .map(|value| (key, value))
                }),
        )
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OwnedBrave(Child);

    impl Drop for OwnedBrave {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[tokio::test]
    async fn cold_start_reuses_one_browser() -> Result<()> {
        cold_start(false).await
    }

    #[tokio::test]
    #[ignore = "Requires a systemd user session and the Brave desktop launcher"]
    async fn systemd_reopens_saved_profile() -> Result<()> {
        cold_start(true).await
    }

    async fn cold_start(managed: bool) -> Result<()> {
        if !Path::new("/usr/bin/brave").is_file() {
            return Ok(());
        }
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let data = dir.join("BraveSoftware/Brave-Browser");
        let mut seed = desktop();
        let mut created = OwnedBrave(
            seed.env("HOME", dir)
                .env("XDG_CONFIG_HOME", dir)
                .env("XDG_CACHE_HOME", dir.join("cache"))
                .env_remove("DBUS_SESSION_BUS_ADDRESS")
                .arg(format!("--user-data-dir={}", data.display()))
                .args([
                    "--headless",
                    "--no-first-run",
                    "--disable-gpu",
                    "--disable-background-networking",
                    "--disable-extensions",
                    "--disable-sync",
                    "--profile-directory=Profile 3",
                    "--enable-automation",
                    "--remote-debugging-port=0",
                    "about:blank",
                ])
                .spawn()?,
        );
        let first_port = tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                if let Ok(info) = fs::read_to_string(data.join("DevToolsActivePort"))
                    && let Some(port) = info.lines().next().and_then(|s| s.parse::<u16>().ok())
                {
                    break port;
                }
                sleep(Duration::from_millis(75)).await;
            }
        })
        .await?;
        let mut first = crate::cdp::Cdp::connect(first_port).await?;
        let args = first
            .browser("Browser.getBrowserCommandLine", serde_json::json!({}))
            .await?;
        let expected = format!("--user-data-dir={}", data.display());
        assert!(
            args["arguments"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a == &expected)
        );
        first
            .browser("Browser.close", serde_json::json!({}))
            .await?;
        tokio::time::timeout(Duration::from_secs(8), async {
            while created.0.try_wait()?.is_none() {
                sleep(Duration::from_millis(75)).await;
            }
            Ok::<_, std::io::Error>(())
        })
        .await??;
        drop(created);
        assert!(data.join("Profile 3/Preferences").is_file());
        assert_eq!(saved_profile(dir)?, "Profile 3");
        let port = std::net::TcpListener::bind("127.0.0.1:0")?
            .local_addr()?
            .port();
        fs::write(
            dir.join("brave-flags.conf"),
            format!(
                "--remote-debugging-port={port}\n--headless\n--disable-gpu\n--no-first-run\n--no-default-browser-check\n--disable-background-networking\n--disable-extensions\n--disable-sync\n"
            ),
        )?;
        let isolated = || {
            let mut command = if managed {
                managed_desktop(dir)
            } else {
                desktop()
            };
            command
                .env("HOME", dir)
                .env("XDG_CONFIG_HOME", dir)
                .env("XDG_CACHE_HOME", dir.join("cache"))
                .env_remove("DBUS_SESSION_BUS_ADDRESS")
                .arg(format!("--user-data-dir={}", data.display()))
                .arg("--enable-automation")
                .arg("about:blank");
            command
        };
        let mut processes = Vec::new();
        for attempt in 0..2 {
            start(dir, port, isolated(), |c| processes.push(OwnedBrave(c))).await?;
            assert_eq!(processes.len(), 1);
            let mut browser = crate::cdp::Cdp::connect(port).await?;
            assert!(!browser.tabs().await?.is_empty());
            let args = browser
                .browser("Browser.getBrowserCommandLine", serde_json::json!({}))
                .await?;
            let launched = args["arguments"].as_array().unwrap();
            assert!(launched.iter().any(|arg| arg == &expected));
            if attempt == 1 {
                browser
                    .browser("Browser.close", serde_json::json!({}))
                    .await?;
            }
            assert!(
                launched
                    .iter()
                    .any(|arg| arg == "--profile-directory=Profile 3")
            );
        }
        tokio::time::timeout(Duration::from_secs(8), async {
            while profile_running(dir) || listener(port).is_ok() {
                sleep(Duration::from_millis(75)).await;
            }
        })
        .await?;
        Ok(())
    }

    #[test]
    fn profile_must_be_saved_and_unambiguous() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("BraveSoftware/Brave-Browser");
        fs::create_dir_all(root.join("Default"))?;
        let state = root.join("Local State");
        fs::write(
            &state,
            r#"{"profile":{"info_cache":{"Default":{}},"last_active_profiles":["Default"]}}"#,
        )?;
        assert!(saved_profile(temp.path()).is_err());
        fs::write(root.join("Default/Preferences"), "{}")?;
        assert_eq!(saved_profile(temp.path())?, "Default");
        fs::write(
            &state,
            r#"{"profile":{"info_cache":{"Default":{},"Profile 1":{}}}}"#,
        )?;
        assert!(saved_profile(temp.path()).is_err());
        fs::write(&state, r#"{"profile":{"info_cache":{"../Default":{}}}}"#)?;
        assert!(saved_profile(temp.path()).is_err());
        Ok(())
    }

    #[test]
    fn only_the_existing_loopback_setup_can_start() {
        let normal = "--remote-debugging-port=9222\n";
        assert!(configured(normal, 9222));
        assert!(!configured("# --remote-debugging-port=9222", 9222));
        assert!(!configured(normal, 9223));
        assert!(!configured(
            &format!("{normal}--remote-debugging-address=0.0.0.0"),
            9222
        ));
        assert!(!configured(
            &format!("{normal}--user-data-dir=/tmp/another"),
            9222
        ));
        assert!(!configured(
            &format!("{normal}--remote-debugging-port=9100"),
            9222
        ));
    }

    #[test]
    fn existing_profile_is_left_alone() -> Result<()> {
        let temp = tempfile::tempdir()?;
        assert!(!profile_running(temp.path()));
        let child = temp.path().join("BraveSoftware/Brave-Browser");
        fs::create_dir_all(&child)?;
        std::os::unix::fs::symlink(
            format!("test-{}", std::process::id()),
            child.join("SingletonLock"),
        )?;
        assert!(profile_running(temp.path()));
        Ok(())
    }
}
