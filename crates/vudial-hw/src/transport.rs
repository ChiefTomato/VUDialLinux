use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::protocol::{Frame, RESPONSE_START, Status};

/// Byte-level link to the hub. Implemented by the serial port and by
/// [`crate::mock::MockTransport`].
pub trait Transport {
    /// Discard any unread input.
    fn drain_input(&mut self) -> Result<()>;

    /// Write all bytes.
    fn write_all(&mut self, bytes: &[u8]) -> Result<()>;

    /// Read one line, without guaranteeing the line terminator is stripped.
    /// Returns [`Error::Timeout`] if no complete line arrives in `timeout`.
    fn read_line(&mut self, timeout: Duration) -> Result<Vec<u8>>;
}

/// Send `request` and wait up to `timeout` for the response.
///
/// Stale input is drained first. Lines that do not start with `<` are skipped.
/// A status reply other than OK becomes [`Error::Status`].
pub fn transact<T: Transport + ?Sized>(
    transport: &mut T,
    request: &Frame,
    timeout: Duration,
) -> Result<Frame> {
    let line = request.encode()?;
    transport.drain_input()?;
    transport.write_all(&line)?;

    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(Error::Timeout);
        }
        let line = transport.read_line(remaining)?;
        if line.trim_ascii().first() != Some(&RESPONSE_START) {
            continue;
        }
        let frame = Frame::decode(&line)?;
        return match frame.status() {
            Some(Ok(Status::Ok)) | None => Ok(frame),
            Some(Ok(status)) => Err(Error::Status(status)),
            Some(Err(e)) => Err(e),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::MockTransport;
    use crate::protocol::{Command, DataType};

    const T: Duration = Duration::from_millis(500);

    fn rescan() -> Frame {
        Frame::new(Command::RescanBus, DataType::None, vec![])
    }

    #[test]
    fn writes_encoded_request() {
        let mut m = MockTransport::new();
        m.reply_status(Status::Ok);
        transact(&mut m, &rescan(), T).unwrap();
        assert_eq!(m.written(), &[b">0C010000\r\n".to_vec()]);
    }

    #[test]
    fn drains_before_write() {
        let mut m = MockTransport::new();
        m.push_stale(b"<0C050002000E\r\n");
        m.reply_status(Status::Ok);
        let f = transact(&mut m, &rescan(), T).unwrap();
        assert_eq!(f.status().unwrap().unwrap(), Status::Ok);
        assert_eq!(m.drain_count(), 1);
    }

    #[test]
    fn returns_data_reply() {
        let mut m = MockTransport::new();
        m.reply_line(b"<0702000401010000\r\n");
        let req = Frame::new(Command::GetDevicesMap, DataType::None, vec![]);
        let f = transact(&mut m, &req, T).unwrap();
        assert_eq!(f.data, vec![1, 1, 0, 0]);
    }

    #[test]
    fn skips_non_response_lines() {
        let mut m = MockTransport::new();
        m.reply_line(b"debug: hello\r\n");
        m.reply_line(b"\r\n");
        m.reply_status(Status::Ok);
        transact(&mut m, &rescan(), T).unwrap();
    }

    #[test]
    fn error_status_is_err() {
        let mut m = MockTransport::new();
        m.reply_status(Status::DeviceOffline);
        assert!(matches!(
            transact(&mut m, &rescan(), T),
            Err(Error::Status(Status::DeviceOffline))
        ));
    }

    #[test]
    fn timeout_is_err() {
        let mut m = MockTransport::new();
        m.reply_timeout();
        assert!(matches!(transact(&mut m, &rescan(), T), Err(Error::Timeout)));
    }

    #[test]
    fn no_reply_is_timeout() {
        let mut m = MockTransport::new();
        assert!(matches!(transact(&mut m, &rescan(), T), Err(Error::Timeout)));
    }

    #[test]
    fn malformed_reply_is_err() {
        let mut m = MockTransport::new();
        m.reply_line(b"<0C0500\r\n");
        assert!(matches!(transact(&mut m, &rescan(), T), Err(Error::Malformed(_))));
    }

    #[test]
    fn oversized_request_is_not_sent() {
        let mut m = MockTransport::new();
        let req = Frame::new(Command::DisplayImgData, DataType::MultipleValue, vec![0; 1001]);
        assert!(matches!(transact(&mut m, &req, T), Err(Error::PayloadTooLarge(_))));
        assert!(m.written().is_empty());
    }
}
