//! Scripted in-memory hub for tests.

use std::collections::VecDeque;
use std::time::Duration;

use crate::error::{Error, Result};
use crate::protocol::{Frame, Status};
use crate::transport::Transport;

#[derive(Debug, Clone)]
enum Input {
    Line(Vec<u8>),
    /// Status reply; its command code is taken from the request it
    /// answers, as the hub echoes it.
    Status(u16),
    Timeout,
}

/// Mock transport. Replies queued with `reply_*` become readable after the
/// next write, mirroring a hub that answers a request. Stale input queued with
/// [`MockTransport::push_stale`] is readable immediately and cleared by a drain.
#[derive(Debug, Default)]
pub struct MockTransport {
    pending: VecDeque<Input>,
    next_reply: Vec<Input>,
    replies: VecDeque<Vec<Input>>,
    written: Vec<Vec<u8>>,
    drains: usize,
}

impl MockTransport {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue input that is already waiting before the next request.
    pub fn push_stale(&mut self, line: &[u8]) {
        self.pending.push_back(Input::Line(line.to_vec()));
    }

    /// Append a line to the reply for the next unanswered request.
    pub fn reply_line(&mut self, line: &[u8]) -> &mut Self {
        self.next_reply.push(Input::Line(line.to_vec()));
        self
    }

    /// Append a status reply (4-byte code, as the hub sends) to the reply for
    /// the next unanswered request. The reply echoes that request's command.
    pub fn reply_status(&mut self, status: Status) -> &mut Self {
        self.next_reply.push(Input::Status(u16::from(status)));
        self.end_reply()
    }

    /// Make a read time out while answering the next unanswered request.
    pub fn reply_timeout(&mut self) -> &mut Self {
        self.next_reply.push(Input::Timeout);
        self.end_reply()
    }

    /// Close the reply being built so further `reply_*` calls answer the
    /// following request. Called automatically by `reply_status` and
    /// `reply_timeout`.
    pub fn end_reply(&mut self) -> &mut Self {
        if !self.next_reply.is_empty() {
            self.replies.push_back(std::mem::take(&mut self.next_reply));
        }
        self
    }

    /// All bytes written, one entry per `write_all` call.
    pub fn written(&self) -> &[Vec<u8>] {
        &self.written
    }

    pub fn drain_count(&self) -> usize {
        self.drains
    }
}

impl Transport for MockTransport {
    fn drain_input(&mut self) -> Result<()> {
        self.drains += 1;
        self.pending.clear();
        Ok(())
    }

    fn write_all(&mut self, bytes: &[u8]) -> Result<()> {
        self.written.push(bytes.to_vec());
        self.end_reply();
        if let Some(reply) = self.replies.pop_front() {
            let cmd = request_cmd(bytes);
            self.pending.extend(reply.into_iter().map(|i| match i {
                Input::Status(code) => Input::Line(status_line(cmd, code)),
                other => other,
            }));
        }
        Ok(())
    }

    fn read_line(&mut self, _timeout: Duration) -> Result<Vec<u8>> {
        match self.pending.pop_front() {
            Some(Input::Line(line)) => Ok(line),
            Some(Input::Status(code)) => Ok(status_line(0, code)),
            Some(Input::Timeout) | None => Err(Error::Timeout),
        }
    }
}

/// Command code of an encoded request line (`>` CC ...), 0 if unparsable.
fn request_cmd(line: &[u8]) -> u8 {
    line.get(1..3)
        .and_then(|h| std::str::from_utf8(h).ok())
        .and_then(|h| u8::from_str_radix(h, 16).ok())
        .unwrap_or(0)
}

fn status_line(cmd: u8, code: u16) -> Vec<u8> {
    let data = u32::from(code).to_be_bytes().to_vec();
    let mut line = Frame { cmd, data_type: 0x05, data }.encode().unwrap();
    line[0] = crate::protocol::RESPONSE_START;
    line
}
