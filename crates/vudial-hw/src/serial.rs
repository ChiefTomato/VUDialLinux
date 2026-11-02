//! Serial transport to the hub (FTDI USB UART).

use std::io::{ErrorKind, Read, Write};
use std::time::{Duration, Instant};

use serialport::{ClearBuffer, DataBits, FlowControl, Parity, SerialPort, SerialPortType, StopBits, TTYPort};

use crate::error::{Error, Result};
use crate::transport::Transport;

pub const HUB_VID: u16 = 0x0403;
pub const HUB_PID: u16 = 0x6015;
pub const BAUD_RATE: u32 = 115_200;

pub struct SerialTransport {
    port: TTYPort,
    /// Bytes read past the last returned line.
    buf: Vec<u8>,
}

impl SerialTransport {
    /// Device paths of all attached ports matching the hub VID/PID.
    pub fn find() -> Result<Vec<String>> {
        Ok(serialport::available_ports()?
            .into_iter()
            .filter(|p| {
                matches!(&p.port_type, SerialPortType::UsbPort(u) if u.vid == HUB_VID && u.pid == HUB_PID)
            })
            .map(|p| p.port_name)
            .collect())
    }

    /// Open `path` at 115200 8N1 with exclusive access.
    pub fn open(path: &str) -> Result<Self> {
        let port = serialport::new(path, BAUD_RATE)
            .data_bits(DataBits::Eight)
            .parity(Parity::None)
            .stop_bits(StopBits::One)
            .flow_control(FlowControl::None)
            .exclusive(true)
            .timeout(Duration::from_millis(200))
            .open_native()?;
        Ok(SerialTransport { port, buf: Vec::new() })
    }
}

impl Transport for SerialTransport {
    fn drain_input(&mut self) -> Result<()> {
        self.buf.clear();
        self.port.clear(ClearBuffer::Input)?;
        Ok(())
    }

    fn write_all(&mut self, bytes: &[u8]) -> Result<()> {
        self.port.write_all(bytes)?;
        self.port.flush()?;
        Ok(())
    }

    fn read_line(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        let deadline = Instant::now() + timeout;
        let mut chunk = [0u8; 256];
        loop {
            if let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
                let rest = self.buf.split_off(pos + 1);
                return Ok(std::mem::replace(&mut self.buf, rest));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(Error::Timeout);
            }
            self.port.set_timeout(remaining)?;
            match self.port.read(&mut chunk) {
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == ErrorKind::TimedOut => return Err(Error::Timeout),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
}
