//! A PipeWire server and a WirePlumber of the test's own, in a temporary
//! folder, with no hardware and no session bus. The desktop's own audio is
//! never opened.

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

const CONFIGURATION: &str = include_str!("pipewire.conf");
const SOCKET: &str = "pipewire-0";

pub struct PrivateServer {
    folder: PathBuf,
    daemons: Vec<Child>,
}

impl PrivateServer {
    pub fn start() -> io::Result<Self> {
        static STARTED: AtomicUsize = AtomicUsize::new(0);
        let number = STARTED.fetch_add(1, Ordering::Relaxed);
        let folder = std::env::temp_dir().join(format!("mixer-{}-{number}", std::process::id()));
        fs::create_dir(&folder)?;
        fs::write(folder.join("pipewire.conf"), CONFIGURATION)?;
        let mut server = Self {
            folder,
            daemons: Vec::new(),
        };
        server.resume()?;
        Ok(server)
    }

    /// Starts both daemons, again after [`stop`](Self::stop).
    pub fn resume(&mut self) -> io::Result<()> {
        tokio::task::block_in_place(|| {
            let pipewire = self
                .command("pipewire")
                .arg("--config")
                .arg(self.folder.join("pipewire.conf"))
                .spawn()?;
            let deadline = Instant::now() + Duration::from_secs(5);
            self.daemons.push(pipewire);
            while !self.socket().exists() {
                if let Some(child) = self.daemons.last_mut()
                    && let Some(status) = child.try_wait()?
                {
                    return Err(io::Error::other(format!(
                        "private PipeWire exited with {status}"
                    )));
                }
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "private PipeWire startup",
                    ));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            self.start_session_manager()
        })
    }

    /// WirePlumber with its policy only: it opens no sound card, no Bluetooth
    /// adapter and no camera.
    pub fn start_session_manager(&mut self) -> io::Result<()> {
        let session_manager = self
            .command("wireplumber")
            .args(["--profile", "policy"])
            .spawn()?;
        self.daemons.push(session_manager);
        Ok(())
    }

    pub fn stop_session_manager(&mut self) -> io::Result<()> {
        self.stop_daemons_after(1)
    }

    pub fn stop(&mut self) -> io::Result<()> {
        self.stop_daemons_after(0)?;
        fs::remove_file(self.socket())
    }

    fn stop_daemons_after(&mut self, kept: usize) -> io::Result<()> {
        tokio::task::block_in_place(|| {
            for mut daemon in self.daemons.drain(kept..).rev() {
                daemon.kill()?;
                daemon.wait()?;
            }
            Ok(())
        })
    }

    pub fn socket(&self) -> PathBuf {
        self.folder.join(SOCKET)
    }

    /// Runs a PipeWire tool against this server, and returns what it printed.
    pub fn tool(&self, program: &str, arguments: &[&str]) -> io::Result<String> {
        tokio::task::block_in_place(|| {
            let Output { stdout, status, .. } = self
                .command(program)
                .stdout(Stdio::piped())
                .args(arguments)
                .output()?;
            if !status.success() {
                return Err(io::Error::other(format!("{program} exited with {status}")));
            }
            Ok(String::from_utf8_lossy(&stdout).into_owned())
        })
    }

    /// The id that PipeWire tools address the node or client with this property
    /// value by.
    pub fn global_id(&self, kind: &str, name: &str) -> io::Result<String> {
        let quoted = format!("\"{name}\"");
        self.tool("pw-cli", &["ls", kind])?
            .split("\tid ")
            .find(|object| object.contains(&quoted))
            .and_then(|object| object.split_once(','))
            .map(|(id, _)| id.to_owned())
            .ok_or_else(|| io::Error::other(format!("no {kind} {name}")))
    }

    fn command(&self, program: &str) -> Command {
        let folder: &Path = &self.folder;
        let mut command = Command::new(program);
        command
            .env("PIPEWIRE_REMOTE", self.socket())
            .env("PIPEWIRE_RUNTIME_DIR", folder)
            .env("XDG_RUNTIME_DIR", folder)
            .env("XDG_CONFIG_HOME", folder)
            .env("XDG_STATE_HOME", folder)
            .env("XDG_DATA_HOME", folder)
            .env("DBUS_SESSION_BUS_ADDRESS", "disabled:")
            .env("DBUS_SYSTEM_BUS_ADDRESS", "disabled:")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }
}

impl Drop for PrivateServer {
    fn drop(&mut self) {
        let _ = self.stop_daemons_after(0);
        let _ = fs::remove_dir_all(&self.folder);
    }
}
