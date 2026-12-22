//! Messages between the bridge and the app: one JSON line each way per connection.

use std::io::{BufRead, BufReader, Error, ErrorKind, Read, Write};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::limits::MAX_MESSAGE_BYTES;

/// Raised whenever [`Request`], [`ToolResult`], or a tool's arguments change incompatibly.
pub(crate) const PROTOCOL_VERSION: u32 = 1;

/// Explains to the agent what went wrong and, where possible, what to do instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolError(pub String);

impl<T: Into<String>> From<T> for ToolError {
    fn from(message: T) -> Self {
        Self(message.into())
    }
}

pub type ToolResult = Result<Value, ToolError>;

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Request {
    pub protocol: u32,
    pub tool: String,
    pub arguments: Value,
}

pub(crate) fn send(mut stream: impl Write, message: &impl Serialize) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    stream.write_all(&line)
}

pub(crate) fn receive<T: DeserializeOwned>(stream: impl Read) -> std::io::Result<T> {
    let mut line = Vec::new();
    BufReader::new(stream.take(MAX_MESSAGE_BYTES)).read_until(b'\n', &mut line)?;
    if line.last() != Some(&b'\n') {
        return Err(Error::new(ErrorKind::UnexpectedEof, "incomplete message"));
    }
    Ok(serde_json::from_slice(&line)?)
}
