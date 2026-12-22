//! Stand-in for systems without Unix sockets.

use std::io;

use async_channel::Receiver;

use crate::tools::Command;
use crate::wire::ToolResult;

pub struct Call {
    pub command: Command,
    pub answer: Answer,
}

pub struct Answer(());

impl Answer {
    pub fn send(self, _result: ToolResult) {}
}

pub struct ControlServer(());

impl ControlServer {
    pub fn start() -> io::Result<(Self, Receiver<Call>)> {
        Err(io::ErrorKind::Unsupported.into())
    }
}
