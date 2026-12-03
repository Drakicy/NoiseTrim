use std::{
    fs::{self, File},
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddrV4, UdpSocket},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use ring::rand::{SecureRandom, SystemRandom};
use tempfile::NamedTempFile;

const ENDPOINT_FILE: &str = "instance.open";
const KEY_LEN: usize = 16;
const RETRY_INTERVAL: Duration = Duration::from_millis(50);

/// One local request is supported: show the window of the instance holding the app lock.
pub struct Reopen {
    socket: UdpSocket,
    key: [u8; KEY_LEN],
    path: PathBuf,
    stop: Arc<AtomicBool>,
    listener: Option<JoinHandle<()>>,
}

impl Reopen {
    // The primary instance holds the file lock while publishing and removing its endpoint.
    pub fn publish(data_dir: &Path) -> Result<Self> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        let mut key = [0; KEY_LEN];
        SystemRandom::new()
            .fill(&mut key)
            .map_err(|_| anyhow::anyhow!("Generate a local activation key"))?;
        let path = data_dir.join(ENDPOINT_FILE);
        let mut file = NamedTempFile::new_in(data_dir)?;
        file.write_all(&socket.local_addr()?.port().to_le_bytes())?;
        file.write_all(&key)?;
        file.persist(&path)
            .context("Publish the window activation endpoint")?;
        Ok(Self {
            socket,
            key,
            path,
            stop: Arc::new(AtomicBool::new(false)),
            listener: None,
        })
    }

    pub fn listen(&mut self, open: impl Fn() + Send + 'static) -> io::Result<()> {
        let socket = self.socket.try_clone()?;
        let key = self.key;
        let stop = self.stop.clone();
        self.listener = Some(
            thread::Builder::new()
                .name("noisetrim-window".into())
                .spawn(move || {
                    let mut request = [0; KEY_LEN + 1];
                    while let Ok((len, sender)) = socket.recv_from(&mut request) {
                        if stop.load(Relaxed) {
                            break;
                        }
                        if len == KEY_LEN && request[..len] == key {
                            open();
                            let _ = socket.send_to(&key, sender);
                        }
                    }
                })?,
        );
        Ok(())
    }
}

impl Drop for Reopen {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        if let Some(listener) = self.listener.take() {
            self.stop.store(true, Relaxed);
            if self
                .socket
                .local_addr()
                .and_then(|address| self.socket.send_to(&[0], address))
                .is_ok()
            {
                let _ = listener.join();
            }
        }
    }
}

pub fn show_existing(data_dir: &Path) -> io::Result<bool> {
    let path = data_dir.join(ENDPOINT_FILE);
    let deadline = Instant::now() + Duration::from_millis(500);
    let mut record = [0; 2 + KEY_LEN];
    let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    client.set_read_timeout(Some(RETRY_INTERVAL))?;
    while Instant::now() < deadline {
        let next_try = Instant::now() + RETRY_INTERVAL;
        if File::open(&path)
            .and_then(|mut file| file.read_exact(&mut record))
            .is_ok()
        {
            let port = u16::from_le_bytes([record[0], record[1]]);
            let endpoint = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
            let key = &record[2..];
            let mut reply = [0; KEY_LEN + 1];
            if client.send_to(key, endpoint).is_ok()
                && let Ok((amount, sender)) = client.recv_from(&mut reply)
                && sender == endpoint.into()
                && &reply[..amount] == key
            {
                return Ok(true);
            }
        }
        thread::sleep(next_try.saturating_duration_since(Instant::now()));
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn a_request_reaches_the_primary_and_the_endpoint_is_removed_on_exit() -> Result<()> {
        let data = tempfile::tempdir()?;
        let (send, receive) = mpsc::channel();
        let mut primary = Reopen::publish(data.path())?;
        primary.listen(move || {
            let _ = send.send(());
        })?;
        assert!(show_existing(data.path())?);
        receive.recv_timeout(Duration::from_secs(1))?;
        drop(primary);
        assert!(!data.path().join(ENDPOINT_FILE).exists());
        Ok(())
    }
}
