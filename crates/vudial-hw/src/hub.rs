//! Hub commands over any [`Transport`].

use std::time::{Duration, Instant};

use crate::eink::{BYTES_PER_COLUMN, PACKED_LEN};
use crate::error::{Error, Result};
use crate::protocol::{Command, DataType, Frame, MAX_TX_DATA_LEN};
use crate::transport::{Transport, transact};

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);
pub const MAX_PERCENT: u8 = 100;
/// Minimum pause between the end of one request and the start of the next.
/// Without a pause the hub silently drops back-to-back info requests
/// (2026-11-06, 6 dials: 59/360 lost at 0 ms). 10–50 ms were loss-free
/// (1800 requests); this doubles 10 ms. Skipped between two [`gap_free`]
/// commands.
pub const DEFAULT_REQUEST_GAP: Duration = Duration::from_millis(20);

/// Commands verified loss-free back-to-back with no gap on 4 dials
/// (2026-11-05, 850 requests). All other commands keep the request gap.
pub fn gap_free(cmd: Command) -> bool {
    matches!(
        cmd,
        Command::SetDialPercSingle | Command::SetDialPercMultiple | Command::SetRgbBacklight
    )
}
/// Wait after PROVISION_DEVICE before rescanning. A 0.2 s wait made the
/// following rescan time out once on hardware; 1 s did not (2026-11-04).
pub const PROVISION_SETTLE: Duration = Duration::from_secs(1);
/// Rescan retries per provisioning round.
pub const PROVISION_RESCAN_RETRIES: usize = 3;
/// Hold-back after SHOW_IMG: further requests to that dial wait this long.
/// A needle and backlight command sent right after SHOW_IMG were both
/// acknowledged OK by the hub but not executed by the dial; after 0.5 s they
/// were (2026-11-05, dial 3). This doubles 0.5 s.
pub const DEFAULT_EINK_SETTLE: Duration = Duration::from_secs(1);
/// Pause after each image chunk. The reference uses 200 ms. On 2026-11-06
/// (dial 5, one upload each) 0–200 ms with the 20 ms request gap all gave
/// correct images; 0 ms delay with 0 ms gap lost a request. 50 ms keeps
/// one step of margin (upload ~1.15 s instead of ~1.7 s).
pub const DEFAULT_CHUNK_DELAY: Duration = Duration::from_millis(50);
/// Image bytes per IMG_DATA request. The reference sends 1000 plus the dial
/// index, which exceeds the 1000-byte request limit; this is the largest
/// whole number of columns that fits beside the index byte (55 columns).
pub const IMG_CHUNK_LEN: usize = (MAX_TX_DATA_LEN - 1) / BYTES_PER_COLUMN * BYTES_PER_COLUMN;
const _: () = assert!(IMG_CHUNK_LEN == 990);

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
    chunk_delay: Duration,
    request_gap: Duration,
    /// End and command of the previous request, for `request_gap`.
    last_request: Option<(Instant, Command)>,
    eink_settle: Duration,
    /// Dials refreshing their e-ink, and until when.
    busy: Vec<(u8, Instant)>,
}

/// Dial indices a request addresses; empty for bus-wide commands.
fn dial_targets(cmd: Command, data: &[u8]) -> Vec<u8> {
    use Command::*;
    match cmd {
        RescanBus | ProvisionDevice | GetDevicesMap | DialPower | ResetAllDevices | RxBufferSize
        | ResetCfg | SetDialRawMultiple => Vec::new(),
        SetDialPercMultiple => data.iter().step_by(2).copied().collect(),
        _ => data.first().copied().into_iter().collect(),
    }
}

impl<T: Transport> Hub<T> {
    pub fn new(transport: T) -> Self {
        Hub {
            transport,
            timeout: DEFAULT_TIMEOUT,
            chunk_delay: DEFAULT_CHUNK_DELAY,
            request_gap: DEFAULT_REQUEST_GAP,
            last_request: None,
            eink_settle: DEFAULT_EINK_SETTLE,
            busy: Vec::new(),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_chunk_delay(mut self, delay: Duration) -> Self {
        self.chunk_delay = delay;
        self
    }

    pub fn with_eink_settle(mut self, settle: Duration) -> Self {
        self.eink_settle = settle;
        self
    }

    pub fn with_request_gap(mut self, gap: Duration) -> Self {
        self.request_gap = gap;
        self
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    pub fn into_inner(self) -> T {
        self.transport
    }

    fn request(&mut self, cmd: Command, data_type: DataType, data: Vec<u8>) -> Result<Frame> {
        if let Some((end, prev)) = self.last_request
            && !(gap_free(prev) && gap_free(cmd))
            && let Some(wait) = self.request_gap.checked_sub(end.elapsed())
        {
            std::thread::sleep(wait);
        }
        let now = Instant::now();
        self.busy.retain(|(_, until)| *until > now);
        let targets = dial_targets(cmd, &data);
        if let Some(until) = self
            .busy
            .iter()
            .filter(|(i, _)| targets.contains(i))
            .map(|(_, until)| *until)
            .max()
        {
            std::thread::sleep(until - now);
        }
        let r = transact(&mut self.transport, &Frame::new(cmd, data_type, data), self.timeout);
        self.last_request = Some((Instant::now(), cmd));
        r
    }

    /// Re-enumerate dials on the bus.
    pub fn rescan_bus(&mut self) -> Result<()> {
        self.request(Command::RescanBus, DataType::None, vec![])?;
        Ok(())
    }

    /// Ask the hub to scan the bus for one unregistered dial and register
    /// it. Repeat (with a rescan in between) until no new dial appears.
    /// Changes hub state; not needed for dials that are already registered.
    pub fn provision(&mut self) -> Result<()> {
        self.request(Command::ProvisionDevice, DataType::None, vec![])?;
        Ok(())
    }

    /// Register all unprovisioned dials, one per round as the hub does:
    /// PROVISION_DEVICE, wait `settle`, rescan (retried up to
    /// [`PROVISION_RESCAN_RETRIES`] times on timeout, waiting `settle` before
    /// each retry), read the device map. Stops when a round adds no dial or
    /// after `max_rounds`. A non-OK reply to PROVISION_DEVICE is not fatal;
    /// the rescan decides whether a dial was added. Returns the online dials
    /// after the last round. Changes hub state.
    pub fn provision_all(&mut self, settle: Duration, max_rounds: usize) -> Result<Vec<u8>> {
        let mut online = self.online_dials()?;
        for _ in 0..max_rounds {
            if let Err(e @ Error::Io(_)) = self.provision() {
                return Err(e);
            }
            std::thread::sleep(settle);
            let mut retries = 0;
            loop {
                match self.rescan_bus() {
                    Ok(()) => break,
                    Err(Error::Timeout) if retries < PROVISION_RESCAN_RETRIES => {
                        retries += 1;
                        std::thread::sleep(settle);
                    }
                    Err(e) => return Err(e),
                }
            }
            let now = self.online_dials()?;
            let grew = now.len() > online.len();
            online = now;
            if !grew {
                break;
            }
        }
        Ok(online)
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
        let (words, rest) = f.data.as_chunks::<4>();
        let ([a, b, c, d], []) = (words, rest) else {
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

    /// Clear the e-ink buffer to white or black.
    pub fn display_clear(&mut self, index: u8, white: bool) -> Result<()> {
        let color = if white { 0 } else { 1 };
        self.request(Command::DisplayClear, DataType::SingleValue, vec![index, color])?;
        Ok(())
    }

    /// Set the write position for following image data.
    pub fn display_goto_xy(&mut self, index: u8, x: u16, y: u16) -> Result<()> {
        let mut data = vec![index];
        data.extend_from_slice(&x.to_be_bytes());
        data.extend_from_slice(&y.to_be_bytes());
        self.request(Command::DisplayGotoXy, DataType::SingleValue, data)?;
        Ok(())
    }

    /// Send packed image bytes; the payload is `[index] + chunk`.
    pub fn display_img_data(&mut self, index: u8, chunk: &[u8]) -> Result<()> {
        let mut data = Vec::with_capacity(1 + chunk.len());
        data.push(index);
        data.extend_from_slice(chunk);
        self.request(Command::DisplayImgData, DataType::SingleValue, data)?;
        Ok(())
    }

    /// Refresh the panel from the buffer.
    /// Show the uploaded image. The dial then refreshes its e-ink; requests
    /// to it are held back for the e-ink settle time (also after an error
    /// reply, since the command may still have been executed).
    pub fn display_show(&mut self, index: u8) -> Result<()> {
        let r = self.request(Command::DisplayShowImg, DataType::SingleValue, vec![index]);
        self.busy.push((index, Instant::now() + self.eink_settle));
        r?;
        Ok(())
    }

    /// Upload a packed image (see [`crate::eink::pack`]) and show it:
    /// clear white, go to (0, 0), send chunks, show.
    pub fn upload_image(&mut self, index: u8, packed: &[u8]) -> Result<()> {
        if packed.len() != PACKED_LEN {
            return Err(Error::InvalidArgument("packed image is not 3600 bytes"));
        }
        self.display_clear(index, true)?;
        self.display_goto_xy(index, 0, 0)?;
        for chunk in packed.chunks(IMG_CHUNK_LEN) {
            self.display_img_data(index, chunk)?;
            std::thread::sleep(self.chunk_delay);
        }
        self.display_show(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;
    use crate::mock::MockTransport;
    use crate::protocol::Status;

    fn hub(m: MockTransport) -> Hub<MockTransport> {
        Hub::new(m)
            .with_timeout(Duration::from_millis(100))
            .with_request_gap(Duration::ZERO)
    }

    #[test]
    fn request_gap_spaces_requests() {
        let gap = Duration::from_millis(40);
        let mut m = MockTransport::new();
        m.reply_status(Status::Ok);
        m.reply_status(Status::Ok);
        let mut h = hub(m).with_request_gap(gap);
        let start = Instant::now();
        h.rescan_bus().unwrap();
        let first = start.elapsed();
        h.rescan_bus().unwrap();
        assert!(first < gap, "first request must not wait");
        assert!(start.elapsed() >= gap);
    }

    #[test]
    fn request_gap_applies_after_error() {
        let gap = Duration::from_millis(40);
        let mut m = MockTransport::new();
        m.reply_status(Status::Busy);
        m.reply_status(Status::Ok);
        let mut h = hub(m).with_request_gap(gap);
        let start = Instant::now();
        assert!(h.rescan_bus().is_err());
        h.rescan_bus().unwrap();
        assert!(start.elapsed() >= gap);
    }

    #[test]
    fn request_gap_skipped_between_gap_free_commands() {
        let gap = Duration::from_millis(200);
        let mut m = MockTransport::new();
        for _ in 0..3 {
            m.reply_status(Status::Ok);
        }
        let mut h = hub(m).with_request_gap(gap);
        let start = Instant::now();
        h.set_percent(0, 10).unwrap();
        h.set_backlight(1, Rgbw::OFF).unwrap();
        h.set_percent_multiple(&[(0, 1), (1, 2)]).unwrap();
        assert!(start.elapsed() < gap);
    }

    #[test]
    fn request_gap_kept_between_set_and_other_commands() {
        let gap = Duration::from_millis(40);
        let mut m = MockTransport::new();
        m.reply_status(Status::Ok);
        m.reply_status(Status::Ok);
        m.reply_status(Status::Ok);
        let mut h = hub(m).with_request_gap(gap);
        let start = Instant::now();
        h.set_percent(0, 10).unwrap();
        h.rescan_bus().unwrap();
        assert!(start.elapsed() >= gap, "set -> other must wait");
        let mid = Instant::now();
        h.set_percent(0, 20).unwrap();
        assert!(mid.elapsed() >= gap, "other -> set must wait");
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
    fn provision_sends_command_and_accepts_ok() {
        let mut m = MockTransport::new();
        m.reply_status(Status::Ok);
        let mut h = hub(m);
        h.provision().unwrap();
        assert_eq!(h.transport().written(), &[b">08010000\r\n".to_vec()]);
    }

    #[test]
    fn provision_all_repeats_until_no_new_dial() {
        let mut m = MockTransport::new();
        m.reply_line(b"<0703000101\r\n").end_reply(); // before: [0]
        m.reply_status(Status::Ok); // provision
        m.reply_status(Status::Ok); // rescan
        m.reply_line(b"<070300020101\r\n").end_reply(); // [0, 1]
        m.reply_status(Status::Busy); // provision: not fatal
        m.reply_timeout(); // rescan timeout, retried
        m.reply_status(Status::Ok);
        m.reply_line(b"<070300020101\r\n").end_reply(); // unchanged: stop
        let mut h = hub(m);
        assert_eq!(h.provision_all(Duration::ZERO, 100).unwrap(), vec![0, 1]);
        assert_eq!(h.transport().written().len(), 8);
    }

    #[test]
    fn provision_all_respects_round_cap() {
        let mut m = MockTransport::new();
        m.reply_line(b"<0703000100\r\n").end_reply(); // before: []
        m.reply_status(Status::Ok);
        m.reply_status(Status::Ok);
        m.reply_line(b"<0703000101\r\n").end_reply(); // [0]
        let mut h = hub(m);
        assert_eq!(h.provision_all(Duration::ZERO, 1).unwrap(), vec![0]);
        assert_eq!(h.transport().written().len(), 4);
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
    fn easing_config_rejects_long_reply() {
        // 18 data bytes: four words plus two extra bytes.
        let mut m = MockTransport::new();
        m.reply_line(b"<180200120000000200000032000000050000000000FF\r\n");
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
    fn display_command_frames() {
        let mut h = ok_hub(4);
        h.display_clear(1, true).unwrap();
        h.display_clear(1, false).unwrap();
        h.display_goto_xy(1, 0x0102, 0x00C7).unwrap();
        h.display_show(1).unwrap();
        assert_eq!(
            written(&h),
            [
                ">0D0200020100\r\n",
                ">0D0200020101\r\n",
                ">0E020005010102 00C7\r\n".replace(' ', "").as_str(),
                ">1002000101\r\n",
            ]
        );
    }

    #[test]
    fn display_img_data_prefixes_index() {
        let mut h = ok_hub(1);
        h.display_img_data(2, &[0xAA, 0x55]).unwrap();
        assert_eq!(written(&h), [">0F02000302AA55\r\n"]);
    }

    #[test]
    fn upload_image_sequence() {
        // clear + goto + 4 chunks (990 * 3 + 630) + show
        let mut h = ok_hub(7).with_chunk_delay(Duration::ZERO);
        let packed: Vec<u8> = (0..PACKED_LEN).map(|i| i as u8).collect();
        h.upload_image(0, &packed).unwrap();

        let w = h.transport().written();
        let cmds: Vec<&[u8]> = w.iter().map(|l| &l[1..3]).collect();
        assert_eq!(cmds, vec![b"0D" as &[u8], b"0E", b"0F", b"0F", b"0F", b"0F", b"10"]);
        let lens: Vec<&[u8]> = w[2..6].iter().map(|l| &l[5..9]).collect();
        // 991 = 0x3DF, 631 = 0x277 (index byte included).
        assert_eq!(lens, vec![b"03DF" as &[u8], b"03DF", b"03DF", b"0277"]);

        // Reassembled image data matches the input.
        let mut data = Vec::new();
        for l in &w[2..6] {
            let mut resp = l.clone();
            resp[0] = crate::protocol::RESPONSE_START;
            let f = Frame::decode(&resp).unwrap();
            assert_eq!(f.data[0], 0);
            data.extend_from_slice(&f.data[1..]);
        }
        assert_eq!(data, packed);
    }

    #[test]
    fn requests_to_refreshing_dial_are_held_back() {
        let settle = Duration::from_millis(80);
        let mut h = ok_hub(4).with_eink_settle(settle);
        h.display_show(1).unwrap();
        let t = Instant::now();
        h.set_percent(2, 10).unwrap();
        h.set_percent_multiple(&[(0, 1), (3, 2)]).unwrap();
        assert!(t.elapsed() < settle, "other dials are not held back");
        h.set_backlight(1, Rgbw::OFF).unwrap();
        assert!(t.elapsed() >= settle * 3 / 4, "the refreshing dial is held back");
        let t = Instant::now();
        let mut h = ok_hub(2).with_eink_settle(settle);
        h.display_show(0).unwrap();
        h.set_percent_multiple(&[(1, 1), (0, 2)]).unwrap();
        assert!(t.elapsed() >= settle * 3 / 4, "multi-dial request including it waits");
    }

    #[test]
    fn bus_commands_are_not_held_back() {
        let settle = Duration::from_millis(80);
        let mut h = ok_hub(2).with_eink_settle(settle);
        h.display_show(0).unwrap();
        let t = Instant::now();
        h.rescan_bus().unwrap();
        assert!(t.elapsed() < settle);
    }

    #[test]
    fn upload_image_rejects_wrong_length() {
        let mut h = ok_hub(0);
        assert!(matches!(h.upload_image(0, &[0; 10]), Err(Error::InvalidArgument(_))));
        assert!(h.transport().written().is_empty());
    }

    #[test]
    fn upload_image_stops_on_error() {
        let mut m = MockTransport::new();
        m.reply_status(Status::Ok);
        m.reply_status(Status::Ok);
        m.reply_status(Status::BadData);
        let mut h = hub(m).with_chunk_delay(Duration::ZERO);
        assert!(matches!(
            h.upload_image(0, &[0; PACKED_LEN]),
            Err(Error::Status(Status::BadData))
        ));
        assert_eq!(h.transport().written().len(), 3);
    }

    #[test]
    fn timeout_propagates() {
        let mut m = MockTransport::new();
        m.reply_timeout();
        assert!(matches!(hub(m).devices_map(), Err(Error::Timeout)));
    }
}
