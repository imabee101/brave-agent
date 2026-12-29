use crate::{
    action::Action,
    browser::{self, Reply},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    env, fs,
    io::ErrorKind,
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::Semaphore,
    time::timeout,
};

const MAX_REQUEST: usize = 2 * 1024 * 1024;
const MAX_RESPONSE: usize = 64 * 1024 * 1024;
const TRANSFER: Duration = Duration::from_secs(5);
const CALL: Duration = Duration::from_secs(52);
type Outcome = Result<Reply, String>;

fn uid() -> Result<u32> {
    Ok(fs::metadata("/proc/self")?.uid())
}

pub fn socket(port: u16) -> Result<PathBuf> {
    let base = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or(PathBuf::from(format!("/run/user/{}", uid()?)));
    Ok(base
        .join("brave-agent")
        .join(format!("control-{port}.sock")))
}

fn check_peer(stream: &UnixStream) -> Result<()> {
    ensure!(
        stream.peer_cred()?.uid() == uid()?,
        "The Brave service must run under the same user account"
    );
    Ok(())
}

async fn send<T: Serialize>(stream: &mut UnixStream, data: &T, limit: usize) -> Result<()> {
    let bytes = serde_json::to_vec(data)?;
    ensure!(
        bytes.len() <= limit,
        "Brave service message exceeds its size limit"
    );
    stream.write_u32(bytes.len() as u32).await?;
    stream.write_all(&bytes).await?;
    Ok(())
}

async fn receive<T: DeserializeOwned>(stream: &mut UnixStream, limit: usize) -> Result<T> {
    let size = stream.read_u32().await? as usize;
    ensure!(
        (1..=limit).contains(&size),
        "Invalid Brave service frame size"
    );
    let mut bytes = vec![0; size];
    stream.read_exact(&mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

async fn handle(mut stream: UnixStream, port: u16) -> Result<()> {
    check_peer(&stream)?;
    let action = timeout(TRANSFER, receive::<Action>(&mut stream, MAX_REQUEST)).await??;
    let result = browser::run(port, action, true)
        .await
        .map_err(|error| format!("{error:#}"));
    timeout(TRANSFER, send(&mut stream, &result, MAX_RESPONSE)).await??;
    Ok(())
}

pub async fn serve(port: u16) -> Result<()> {
    let path = socket(port)?;
    let dir = path.parent().context("Missing runtime directory")?;
    match fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => (),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e).context("Create the private Brave service directory"),
    }
    let meta = dir.symlink_metadata()?;
    ensure!(
        meta.is_dir() && meta.uid() == uid()? && meta.mode() & 0o077 == 0,
        "Brave requires a private runtime directory owned by this user"
    );
    let lock = fs::File::open(dir)?;
    lock.try_lock()
        .context("A Brave service is already running")?;
    if let Ok(meta) = path.symlink_metadata() {
        ensure!(
            meta.file_type().is_socket() && meta.uid() == uid()?,
            "Refusing to replace an unrelated file"
        );
        match UnixStream::connect(&path).await {
            Ok(_) => bail!("The Brave service socket is in use"),
            Err(e) if e.kind() == ErrorKind::ConnectionRefused => fs::remove_file(&path)?,
            Err(e) => return Err(e.into()),
        }
    }
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    let slots = Arc::new(Semaphore::new(16));
    loop {
        let permit = slots.clone().acquire_owned().await?;
        let (stream, _) = listener.accept().await?;
        tokio::spawn(async move {
            let _permit = permit;
            let _ = handle(stream, port).await;
        });
    }
}

pub async fn execute(port: u16, action: Action) -> Result<Reply> {
    let mut client = match timeout(TRANSFER, UnixStream::connect(socket(port)?)).await? {
        Ok(client) => client,
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::ConnectionRefused
            ) =>
        {
            return browser::run(port, action, false).await;
        }
        Err(error) => return Err(error).context("Connect to the Brave user service"),
    };
    check_peer(&client)?;
    let exchange = async {
        send(&mut client, &action, MAX_REQUEST).await?;
        receive::<Outcome>(&mut client, MAX_RESPONSE).await
    };
    let result = timeout(CALL, exchange)
        .await
        .context("Brave service timed out. Check the page before retrying.")?
        .context("Lost the Brave service response. Check the page before retrying.")?;
    result.map_err(anyhow::Error::msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::Empty;

    #[tokio::test]
    async fn detects_invalid_frames_and_keeps_errors_out_of_logs() -> Result<()> {
        let (mut a, mut b) = UnixStream::pair()?;
        check_peer(&a)?;
        a.write_u32(u32::MAX).await?;
        assert!(receive::<Action>(&mut b, MAX_REQUEST).await.is_err());
        send(&mut a, &Action::Status(Empty {}), MAX_REQUEST).await?;
        assert!(matches!(
            receive::<Action>(&mut b, MAX_REQUEST).await?,
            Action::Status(_)
        ));
        Ok(())
    }
}
