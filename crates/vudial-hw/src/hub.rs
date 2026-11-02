//! Hub commands over any [`Transport`].

use std::time::Duration;

use crate::error::Result;
use crate::protocol::{Command, DataType, Frame};
use crate::transport::{Transport, transact};

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);

/// Version strings reported per dial.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialInfo {
    pub build: String,
    pub firmware: String,
    pub hardware: String,
    pub protocol: String,
}

pub struct Hub<T: Transport> {
    transport: T,
    timeout: Duration,
}

impl<T: Transport> Hub<T> {
    pub fn new(transport: T) -> Self {
        Hub {
            transport,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    pub fn into_inner(self) -> T {
        self.transport
    }

    fn request(&mut self, cmd: Command, data_type: DataType, data: Vec<u8>) -> Result<Frame> {
        transact(&mut self.transport, &Frame::new(cmd, data_type, data), self.timeout)
    }

    /// Re-enumerate dials on the bus.
    pub fn rescan_bus(&mut self) -> Result<()> {
        self.request(Command::RescanBus, DataType::None, vec![])?;
        Ok(())
    }

    /// Online state per bus slot; the slot index is the position.
    pub fn devices_map(&mut self) -> Result<Vec<bool>> {
        let f = self.request(Command::GetDevicesMap, DataType::None, vec![])?;
        Ok(f.data.iter().map(|&b| b == 1).collect())
    }

    /// Bus indices of online dials.
    pub fn online_dials(&mut self) -> Result<Vec<u8>> {
        Ok(self
            .devices_map()?
            .iter()
            .enumerate()
            .filter(|(_, online)| **online)
            .map(|(i, _)| i as u8)
            .collect())
    }

    /// Hardware UID of the dial at `index`, as an uppercase hex string.
    pub fn device_uid(&mut self, index: u8) -> Result<String> {
        let f = self.request(Command::GetDeviceUid, DataType::SingleValue, vec![index])?;
        Ok(f.data.iter().map(|b| format!("{b:02X}")).collect())
    }

    fn info_string(&mut self, cmd: Command, index: u8) -> Result<String> {
        let f = self.request(cmd, DataType::SingleValue, vec![index])?;
        Ok(String::from_utf8_lossy(&f.data)
            .trim_end_matches('\0')
            .trim()
            .to_string())
    }

    pub fn build_info(&mut self, index: u8) -> Result<String> {
        self.info_string(Command::GetBuildInfo, index)
    }

    pub fn fw_info(&mut self, index: u8) -> Result<String> {
        self.info_string(Command::GetFwInfo, index)
    }

    pub fn hw_info(&mut self, index: u8) -> Result<String> {
        self.info_string(Command::GetHwInfo, index)
    }

    pub fn protocol_info(&mut self, index: u8) -> Result<String> {
        self.info_string(Command::GetProtocolInfo, index)
    }

    pub fn dial_info(&mut self, index: u8) -> Result<DialInfo> {
        Ok(DialInfo {
            build: self.build_info(index)?,
            firmware: self.fw_info(index)?,
            hardware: self.hw_info(index)?,
            protocol: self.protocol_info(index)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;
    use crate::mock::MockTransport;
    use crate::protocol::Status;

    fn hub(m: MockTransport) -> Hub<MockTransport> {
        Hub::new(m).with_timeout(Duration::from_millis(100))
    }

    #[test]
    fn rescan_sends_command_and_accepts_ok() {
        let mut m = MockTransport::new();
        m.reply_status(Status::Ok);
        let mut h = hub(m);
        h.rescan_bus().unwrap();
        assert_eq!(h.transport().written(), &[b">0C010000\r\n".to_vec()]);
    }

    #[test]
    fn rescan_error_status() {
        let mut m = MockTransport::new();
        m.reply_status(Status::Busy);
        assert!(matches!(hub(m).rescan_bus(), Err(Error::Status(Status::Busy))));
    }

    #[test]
    fn devices_map_parses_slots() {
        let mut m = MockTransport::new();
        m.reply_line(b"<070300050100010100\r\n");
        let mut h = hub(m);
        assert_eq!(h.devices_map().unwrap(), vec![true, false, true, true, false]);
        assert_eq!(h.transport().written(), &[b">07010000\r\n".to_vec()]);
    }

    #[test]
    fn online_dials_returns_indices() {
        let mut m = MockTransport::new();
        m.reply_line(b"<0703000400010001\r\n");
        assert_eq!(hub(m).online_dials().unwrap(), vec![1, 3]);
    }

    #[test]
    fn device_uid_request_and_hex() {
        let mut m = MockTransport::new();
        m.reply_line(b"<0B0200043A00bc7f\r\n");
        let mut h = hub(m);
        assert_eq!(h.device_uid(2).unwrap(), "3A00BC7F");
        assert_eq!(h.transport().written(), &[b">0B02000102\r\n".to_vec()]);
    }

    #[test]
    fn info_decodes_string() {
        let mut m = MockTransport::new();
        // "v1.2" followed by a NUL terminator.
        m.reply_line(b"<2002000576312E3200\r\n");
        let mut h = hub(m);
        assert_eq!(h.fw_info(0).unwrap(), "v1.2");
        assert_eq!(h.transport().written(), &[b">2002000100\r\n".to_vec()]);
    }

    #[test]
    fn dial_info_queries_all_four() {
        let mut m = MockTransport::new();
        for s in [b"<19020001" as &[u8], b"<20020001", b"<21020001", b"<22020001"] {
            let mut line = s.to_vec();
            line.extend_from_slice(b"41\r\n");
            m.reply_line(&line).end_reply();
        }
        let mut h = hub(m);
        let info = h.dial_info(1).unwrap();
        assert_eq!(info.build, "A");
        assert_eq!(info.protocol, "A");
        let cmds: Vec<&[u8]> = h.transport().written().iter().map(|w| &w[1..3]).collect();
        assert_eq!(cmds, vec![b"19" as &[u8], b"20", b"21", b"22"]);
    }

    #[test]
    fn timeout_propagates() {
        let mut m = MockTransport::new();
        m.reply_timeout();
        assert!(matches!(hub(m).devices_map(), Err(Error::Timeout)));
    }
}
