//! App side of the connection: accepts calls on background threads and queues them for the UI
//! thread, which is the only place the project may be touched.

use std::io;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use async_channel::{Receiver, Sender};

use crate::endpoint;
use crate::tools::Command;
use crate::wire::{self, PROTOCOL_VERSION, Request, ToolResult};

/// How long a connected client may take to send its request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// One command waiting to be carried out.
pub struct Call {
    pub command: Command,
    pub answer: Answer,
}

/// Where the result of one command goes.
pub struct Answer(mpsc::Sender<ToolResult>);

impl Answer {
    pub fn send(self, result: ToolResult) {
        // The agent may have given up waiting.
        let _ = self.0.send(result);
    }
}

/// Listens until dropped.
pub struct ControlServer {
    path: PathBuf,
    stopping: Arc<AtomicBool>,
}

impl ControlServer {
    /// Start listening. Calls arrive on the returned channel; nothing runs while it is quiet.
    pub fn start() -> io::Result<(Self, Receiver<Call>)> {
        Self::start_in(&endpoint::default_dir()?)
    }

    pub fn start_in(dir: &Path) -> io::Result<(Self, Receiver<Call>)> {
        let path = endpoint::prepare(dir)?;
        let listener = UnixListener::bind(&path)?;
        let stopping = Arc::new(AtomicBool::new(false));
        let (calls_tx, calls_rx) = async_channel::unbounded();
        let stop = Arc::clone(&stopping);
        std::thread::Builder::new()
            .name("control-server".into())
            .spawn(move || accept(&listener, &calls_tx, &stop))?;
        Ok((Self { path, stopping }, calls_rx))
    }
}

impl Drop for ControlServer {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        // Wakes the accept loop so it can see the flag.
        let _ = UnixStream::connect(&self.path);
        let _ = std::fs::remove_file(&self.path);
    }
}

fn accept(listener: &UnixListener, calls: &Sender<Call>, stopping: &AtomicBool) {
    for stream in listener.incoming() {
        if stopping.load(Ordering::Acquire) {
            return;
        }
        let Ok(stream) = stream else {
            // Out of file handles or similar: do not spin until it clears.
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        let calls = calls.clone();
        let _ = std::thread::Builder::new()
            .name("control-call".into())
            .spawn(move || {
                let result = serve(&stream, &calls);
                let _ = wire::send(&stream, &result);
            });
    }
}

fn serve(stream: &UnixStream, calls: &Sender<Call>) -> ToolResult {
    let _ = stream.set_read_timeout(Some(REQUEST_TIMEOUT));
    let request: Request = wire::receive(stream).map_err(|e| format!("invalid request: {e}"))?;
    if request.protocol != PROTOCOL_VERSION {
        return Err(
            "The running app and this connection are different versions. \
                    Restart both the app and the agent session."
                .into(),
        );
    }
    let command = Command::parse(&request.tool, request.arguments)?;
    let (answer, answered) = mpsc::channel();
    let closed = "The app is shutting down.";
    calls
        .send_blocking(Call {
            command,
            answer: Answer(answer),
        })
        .map_err(|_| closed)?;
    answered.recv().map_err(|_| closed)?
}
