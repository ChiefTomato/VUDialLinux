//! Hub commands over any [`Transport`].

use std::time::Duration;

use crate::error::{Error, Result};
use crate::protocol::{Command, DataType, Frame};
use crate::transport::{Transport, transact};

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);
pub const MAX_PERCENT: u8 = 100;

/// Backlight channel levels, 0–255 each.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rgbw {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub w: u8,
}

impl Rgbw {
    pub const OFF: Rgbw = Rgbw { r: 0, g: 0, b: 0, w: 0 };

    pub const fn new(r: u8, g: u8, b: u8, w: u8) -> Self {
        Rgbw { r, g, b, w }
    }
}

/// Needle and backlight easing parameters of one dial.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EasingConfig {
    pub dial_step: u32,
    pub dial_period: u32,
    pub backlight_step: u32,
    pub backlight_period: u32,
}

fn check_percent(percent: u8) -> Result<()> {
    if percent > MAX_PERCENT {
        return Err(Error::InvalidArgument("percent above 100"));
    }
    Ok(())
}

/// `[index, value as 4 big-endian bytes]`, used by calibration and easing.
fn index_u32(index: u8, value: u32) -> Vec<u8> {
    let mut data = vec![index];
    data.extend_from_slice(&value.to_be_bytes());
    data
}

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

    /// Move the needle of dial `index` to `percent` (0–100).
    pub fn set_percent(&mut self, index: u8, percent: u8) -> Result<()> {
        check_percent(percent)?;
        self.request(Command::SetDialPercSingle, DataType::KeyValue, vec![index, percent])?;
        Ok(())
    }

    /// Set several dials in one request, as `(index, percent)` pairs.
    pub fn set_percent_multiple(&mut self, values: &[(u8, u8)]) -> Result<()> {
        if values.is_empty() {
            return Err(Error::InvalidArgument("no dial values"));
        }
        let mut data = Vec::with_capacity(values.len() * 2);
        for &(index, percent) in values {
            check_percent(percent)?;
            data.extend_from_slice(&[index, percent]);
        }
        self.request(Command::SetDialPercMultiple, DataType::KeyValue, data)?;
        Ok(())
    }

    /// Set the raw needle position of dial `index`.
    pub fn set_raw(&mut self, index: u8, value: u16) -> Result<()> {
        let [hi, lo] = value.to_be_bytes();
        self.request(Command::SetDialRawSingle, DataType::KeyValue, vec![index, hi, lo])?;
        Ok(())
    }

    pub fn set_backlight(&mut self, index: u8, c: Rgbw) -> Result<()> {
        self.request(
            Command::SetRgbBacklight,
            DataType::MultipleValue,
            vec![index, c.r, c.g, c.b, c.w],
        )?;
        Ok(())
    }

    /// Store `value` as the raw position for 100 %.
    pub fn calibrate_max(&mut self, index: u8, value: u32) -> Result<()> {
        self.request(Command::SetDialCalibrateMax, DataType::KeyValue, index_u32(index, value))?;
        Ok(())
    }

    /// Store `value` as the raw position for 50 %.
    pub fn calibrate_half(&mut self, index: u8, value: u32) -> Result<()> {
        self.request(Command::SetDialCalibrateHalf, DataType::KeyValue, index_u32(index, value))?;
        Ok(())
    }

    fn set_easing(&mut self, cmd: Command, index: u8, value: u32) -> Result<()> {
        self.request(cmd, DataType::SingleValue, index_u32(index, value))?;
        Ok(())
    }

    pub fn set_dial_easing_step(&mut self, index: u8, step: u32) -> Result<()> {
        self.set_easing(Command::SetDialEasingStep, index, step)
    }

    pub fn set_dial_easing_period(&mut self, index: u8, period: u32) -> Result<()> {
        self.set_easing(Command::SetDialEasingPeriod, index, period)
    }

    pub fn set_backlight_easing_step(&mut self, index: u8, step: u32) -> Result<()> {
        self.set_easing(Command::SetBacklightEasingStep, index, step)
    }

    pub fn set_backlight_easing_period(&mut self, index: u8, period: u32) -> Result<()> {
        self.set_easing(Command::SetBacklightEasingPeriod, index, period)
    }

    /// Write all four easing parameters.
    pub fn set_easing_config(&mut self, index: u8, c: EasingConfig) -> Result<()> {
        self.set_dial_easing_step(index, c.dial_step)?;
        self.set_dial_easing_period(index, c.dial_period)?;
        self.set_backlight_easing_step(index, c.backlight_step)?;
        self.set_backlight_easing_period(index, c.backlight_period)
    }

    /// Read the easing parameters: four big-endian u32 values in the order
    /// dial step, dial period, backlight step, backlight period.
    pub fn easing_config(&mut self, index: u8) -> Result<EasingConfig> {
        let f = self.request(Command::GetEasingConfig, DataType::SingleValue, vec![index])?;
        let (words, _) = f.data.as_chunks::<4>();
        let [a, b, c, d] = words else {
            return Err(Error::Malformed("easing config is not 16 bytes"));
        };
        Ok(EasingConfig {
            dial_step: u32::from_be_bytes(*a),
            dial_period: u32::from_be_bytes(*b),
            backlight_step: u32::from_be_bytes(*c),
            backlight_period: u32::from_be_bytes(*d),
        })
    }

    /// Switch power to all dials on the bus. The command carries no dial index.
    pub fn set_dial_power(&mut self, on: bool) -> Result<()> {
        self.request(Command::DialPower, DataType::SingleValue, vec![on as u8])?;
        Ok(())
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

    fn ok_hub(replies: usize) -> Hub<MockTransport> {
        let mut m = MockTransport::new();
        for _ in 0..replies {
            m.reply_status(Status::Ok);
        }
        hub(m)
    }

    fn written(h: &Hub<MockTransport>) -> Vec<String> {
        h.transport()
            .written()
            .iter()
            .map(|w| String::from_utf8(w.clone()).unwrap())
            .collect()
    }

    #[test]
    fn set_percent_frame() {
        let mut h = ok_hub(1);
        h.set_percent(3, 100).unwrap();
        assert_eq!(written(&h), [">030400020364\r\n"]);
    }

    #[test]
    fn set_percent_rejects_above_100() {
        let mut h = ok_hub(1);
        assert!(matches!(h.set_percent(0, 101), Err(Error::InvalidArgument(_))));
        assert!(h.transport().written().is_empty());
    }

    #[test]
    fn set_percent_multiple_frame() {
        let mut h = ok_hub(1);
        h.set_percent_multiple(&[(0, 10), (1, 0), (2, 100)]).unwrap();
        assert_eq!(written(&h), [">0404000600 0A 0100 0264\r\n".replace(' ', "")]);
    }

    #[test]
    fn set_percent_multiple_rejects_bad_input() {
        let mut h = ok_hub(2);
        assert!(matches!(h.set_percent_multiple(&[]), Err(Error::InvalidArgument(_))));
        assert!(matches!(
            h.set_percent_multiple(&[(0, 50), (1, 200)]),
            Err(Error::InvalidArgument(_))
        ));
        assert!(h.transport().written().is_empty());
    }

    #[test]
    fn set_raw_frame() {
        let mut h = ok_hub(1);
        h.set_raw(1, 0xABCD).unwrap();
        assert_eq!(written(&h), [">01040003 01ABCD\r\n".replace(' ', "")]);
    }

    #[test]
    fn set_backlight_frame() {
        let mut h = ok_hub(1);
        h.set_backlight(2, Rgbw::new(0xFF, 0x80, 0x00, 0x10)).unwrap();
        assert_eq!(written(&h), [">13030005 02FF800010\r\n".replace(' ', "")]);
    }

    #[test]
    fn calibrate_frames() {
        let mut h = ok_hub(2);
        h.calibrate_max(1, 0x0001_0203).unwrap();
        h.calibrate_half(1, 0x10).unwrap();
        assert_eq!(
            written(&h),
            [">05040005 0100010203\r\n".replace(' ', ""), ">06040005 0100000010\r\n".replace(' ', "")]
        );
    }

    #[test]
    fn easing_setter_frames() {
        let mut h = ok_hub(4);
        h.set_easing_config(
            0,
            EasingConfig { dial_step: 1, dial_period: 2, backlight_step: 3, backlight_period: 4 },
        )
        .unwrap();
        assert_eq!(
            written(&h),
            [
                ">14020005 0000000001\r\n".replace(' ', ""),
                ">15020005 0000000002\r\n".replace(' ', ""),
                ">16020005 0000000003\r\n".replace(' ', ""),
                ">17020005 0000000004\r\n".replace(' ', ""),
            ]
        );
    }

    #[test]
    fn easing_config_decodes() {
        let mut m = MockTransport::new();
        m.reply_line(b"<18020010000000020000003200000005000000C8\r\n");
        let mut h = hub(m);
        assert_eq!(
            h.easing_config(1).unwrap(),
            EasingConfig { dial_step: 2, dial_period: 50, backlight_step: 5, backlight_period: 200 }
        );
        assert_eq!(written(&h), [">1802000101\r\n"]);
    }

    #[test]
    fn easing_config_rejects_short_reply() {
        let mut m = MockTransport::new();
        m.reply_line(b"<1802000400000002\r\n");
        assert!(matches!(hub(m).easing_config(0), Err(Error::Malformed(_))));
    }

    #[test]
    fn dial_power_frames() {
        let mut h = ok_hub(2);
        h.set_dial_power(true).unwrap();
        h.set_dial_power(false).unwrap();
        assert_eq!(written(&h), [">0A02000101\r\n", ">0A02000100\r\n"]);
    }

    #[test]
    fn set_command_error_status() {
        let mut m = MockTransport::new();
        m.reply_status(Status::DeviceOffline);
        assert!(matches!(
            hub(m).set_percent(5, 50),
            Err(Error::Status(Status::DeviceOffline))
        ));
    }

    #[test]
    fn timeout_propagates() {
        let mut m = MockTransport::new();
        m.reply_timeout();
        assert!(matches!(hub(m).devices_map(), Err(Error::Timeout)));
    }
}
