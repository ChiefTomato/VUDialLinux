//! Hub wire protocol: ASCII hex frames.
//!
//! Request: `>` CC TT LLLL DATA.. `\r\n` (uppercase hex). Response: same layout
//! starting with `<`. LLLL is the number of data bytes, not hex characters.

use crate::error::{Error, Result};

pub const REQUEST_START: u8 = b'>';
pub const RESPONSE_START: u8 = b'<';
pub const LINE_END: &[u8] = b"\r\n";
/// Header length in characters: start char + cmd + type + length.
pub const HEADER_LEN: usize = 9;
/// Maximum request payload in bytes accepted by the hub.
pub const MAX_TX_DATA_LEN: usize = 1000;
/// Maximum response payload in bytes sent by the hub.
pub const MAX_RX_DATA_LEN: usize = 5000;

/// Hub command codes. Firmware/bootloader and debug commands (0xF3–0xFD) are
/// intentionally omitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Command {
    SetDialRawSingle = 0x01,
    SetDialRawMultiple = 0x02,
    SetDialPercSingle = 0x03,
    SetDialPercMultiple = 0x04,
    SetDialCalibrateMax = 0x05,
    SetDialCalibrateHalf = 0x06,
    GetDevicesMap = 0x07,
    ProvisionDevice = 0x08,
    ResetAllDevices = 0x09,
    DialPower = 0x0A,
    GetDeviceUid = 0x0B,
    RescanBus = 0x0C,
    DisplayClear = 0x0D,
    DisplayGotoXy = 0x0E,
    DisplayImgData = 0x0F,
    DisplayShowImg = 0x10,
    RxBufferSize = 0x11,
    ResetCfg = 0x12,
    SetRgbBacklight = 0x13,
    SetDialEasingStep = 0x14,
    SetDialEasingPeriod = 0x15,
    SetBacklightEasingStep = 0x16,
    SetBacklightEasingPeriod = 0x17,
    GetEasingConfig = 0x18,
    GetBuildInfo = 0x19,
    GetFwInfo = 0x20,
    GetHwInfo = 0x21,
    GetProtocolInfo = 0x22,
}

impl TryFrom<u8> for Command {
    type Error = Error;

    fn try_from(v: u8) -> Result<Self> {
        use Command::*;
        Ok(match v {
            0x01 => SetDialRawSingle,
            0x02 => SetDialRawMultiple,
            0x03 => SetDialPercSingle,
            0x04 => SetDialPercMultiple,
            0x05 => SetDialCalibrateMax,
            0x06 => SetDialCalibrateHalf,
            0x07 => GetDevicesMap,
            0x08 => ProvisionDevice,
            0x09 => ResetAllDevices,
            0x0A => DialPower,
            0x0B => GetDeviceUid,
            0x0C => RescanBus,
            0x0D => DisplayClear,
            0x0E => DisplayGotoXy,
            0x0F => DisplayImgData,
            0x10 => DisplayShowImg,
            0x11 => RxBufferSize,
            0x12 => ResetCfg,
            0x13 => SetRgbBacklight,
            0x14 => SetDialEasingStep,
            0x15 => SetDialEasingPeriod,
            0x16 => SetBacklightEasingStep,
            0x17 => SetBacklightEasingPeriod,
            0x18 => GetEasingConfig,
            0x19 => GetBuildInfo,
            0x20 => GetFwInfo,
            0x21 => GetHwInfo,
            0x22 => GetProtocolInfo,
            _ => return Err(Error::Malformed("unknown command code")),
        })
    }
}

/// Payload data types. The reference assigns 0x04 to both "key value pair"
/// and "multiple key value"; a single variant covers both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DataType {
    None = 0x01,
    SingleValue = 0x02,
    MultipleValue = 0x03,
    KeyValue = 0x04,
    StatusCode = 0x05,
}

impl TryFrom<u8> for DataType {
    type Error = Error;

    fn try_from(v: u8) -> Result<Self> {
        Ok(match v {
            0x01 => DataType::None,
            0x02 => DataType::SingleValue,
            0x03 => DataType::MultipleValue,
            0x04 => DataType::KeyValue,
            0x05 => DataType::StatusCode,
            _ => return Err(Error::Malformed("unknown data type")),
        })
    }
}

/// Hub status codes carried in a `StatusCode` reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Status {
    Ok,
    Fail,
    Busy,
    Timeout,
    BadData,
    ProtocolError,
    NoMemory,
    InvalidArgument,
    BadAddress,
    Forbidden,
    AlreadyExists,
    Unsupported,
    NotImplemented,
    MalformedPackage,
    RecursiveCall,
    DataMismatch,
    DeviceOffline,
    ModuleNotInit,
    I2cError,
    UsartError,
    SpiError,
    BtlNoDevice,
    BtlInvalidState,
    BtlInvalidRequest,
    /// Code not listed in the reference.
    Other(u16),
}

impl From<u16> for Status {
    fn from(v: u16) -> Self {
        use Status::*;
        match v {
            0x0000 => Ok,
            0x0001 => Fail,
            0x0002 => Busy,
            0x0003 => Timeout,
            0x0004 => BadData,
            0x0005 => ProtocolError,
            0x0006 => NoMemory,
            0x0007 => InvalidArgument,
            0x0008 => BadAddress,
            0x0009 => Forbidden,
            0x000B => AlreadyExists,
            0x000C => Unsupported,
            0x000D => NotImplemented,
            0x000E => MalformedPackage,
            0x0010 => RecursiveCall,
            0x0011 => DataMismatch,
            0x0012 => DeviceOffline,
            0x0013 => ModuleNotInit,
            0x0014 => I2cError,
            0x0015 => UsartError,
            0x0016 => SpiError,
            0xE001 => BtlNoDevice,
            0xE002 => BtlInvalidState,
            0xE003 => BtlInvalidRequest,
            other => Other(other),
        }
    }
}

impl From<Status> for u16 {
    fn from(s: Status) -> u16 {
        use Status::*;
        match s {
            Ok => 0x0000,
            Fail => 0x0001,
            Busy => 0x0002,
            Timeout => 0x0003,
            BadData => 0x0004,
            ProtocolError => 0x0005,
            NoMemory => 0x0006,
            InvalidArgument => 0x0007,
            BadAddress => 0x0008,
            Forbidden => 0x0009,
            AlreadyExists => 0x000B,
            Unsupported => 0x000C,
            NotImplemented => 0x000D,
            MalformedPackage => 0x000E,
            RecursiveCall => 0x0010,
            DataMismatch => 0x0011,
            DeviceOffline => 0x0012,
            ModuleNotInit => 0x0013,
            I2cError => 0x0014,
            UsartError => 0x0015,
            SpiError => 0x0016,
            BtlNoDevice => 0xE001,
            BtlInvalidState => 0xE002,
            BtlInvalidRequest => 0xE003,
            Other(v) => v,
        }
    }
}

/// One protocol frame. Command and data type are kept raw so that responses
/// with codes outside the known set still decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub cmd: u8,
    pub data_type: u8,
    pub data: Vec<u8>,
}

impl Frame {
    pub fn new(cmd: Command, data_type: DataType, data: Vec<u8>) -> Self {
        Frame {
            cmd: cmd as u8,
            data_type: data_type as u8,
            data,
        }
    }

    pub fn command(&self) -> Result<Command> {
        Command::try_from(self.cmd)
    }

    pub fn kind(&self) -> Result<DataType> {
        DataType::try_from(self.data_type)
    }

    /// Status carried by a `StatusCode` frame, or `None` for other data types.
    ///
    /// The payload is a big-endian integer of 1–4 bytes; the hub sends 4.
    pub fn status(&self) -> Option<Result<Status>> {
        if self.data_type != DataType::StatusCode as u8 {
            return None;
        }
        if self.data.is_empty() || self.data.len() > 4 {
            return Some(Err(Error::Malformed("status payload is not 1-4 bytes")));
        }
        let code = self.data.iter().fold(0u32, |acc, &b| acc << 8 | b as u32);
        Some(match u16::try_from(code) {
            Ok(code) => Ok(Status::from(code)),
            Err(_) => Err(Error::Malformed("status code out of range")),
        })
    }

    /// Encode as a request line, including the trailing `\r\n`.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.data.len() > MAX_TX_DATA_LEN {
            return Err(Error::PayloadTooLarge(self.data.len()));
        }
        let mut out = Vec::with_capacity(HEADER_LEN + self.data.len() * 2 + LINE_END.len());
        out.push(REQUEST_START);
        push_hex(&mut out, &[self.cmd, self.data_type]);
        push_hex(&mut out, &(self.data.len() as u16).to_be_bytes());
        push_hex(&mut out, &self.data);
        out.extend_from_slice(LINE_END);
        Ok(out)
    }

    /// Decode a response line. Surrounding whitespace (including `\r\n`) is
    /// ignored; hex digits are accepted in either case.
    pub fn decode(line: &[u8]) -> Result<Self> {
        let line = line.trim_ascii();
        if line.first() != Some(&RESPONSE_START) {
            return Err(Error::Malformed("missing '<' start character"));
        }
        if line.len() < HEADER_LEN {
            return Err(Error::Malformed("shorter than header"));
        }
        let header = parse_hex(&line[1..HEADER_LEN])?;
        let declared = u16::from_be_bytes([header[2], header[3]]) as usize;
        let payload = &line[HEADER_LEN..];
        if !payload.len().is_multiple_of(2) {
            return Err(Error::Malformed("odd number of hex digits in payload"));
        }
        let data = parse_hex(payload)?;
        if data.len() != declared {
            return Err(Error::LengthMismatch {
                declared,
                actual: data.len(),
            });
        }
        if data.len() > MAX_RX_DATA_LEN {
            return Err(Error::Malformed("payload exceeds hub limit"));
        }
        Ok(Frame {
            cmd: header[0],
            data_type: header[1],
            data,
        })
    }
}

const HEX: &[u8; 16] = b"0123456789ABCDEF";

fn push_hex(out: &mut Vec<u8>, bytes: &[u8]) {
    for b in bytes {
        out.push(HEX[(b >> 4) as usize]);
        out.push(HEX[(b & 0x0F) as usize]);
    }
}

fn hex_val(c: u8) -> Result<u8> {
    match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        _ => Err(Error::Malformed("invalid hex digit")),
    }
}

fn parse_hex(s: &[u8]) -> Result<Vec<u8>> {
    s.as_chunks::<2>()
        .0
        .iter()
        .map(|[hi, lo]| Ok(hex_val(*hi)? << 4 | hex_val(*lo)?))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_percent_single() {
        let f = Frame::new(Command::SetDialPercSingle, DataType::KeyValue, vec![0, 50]);
        assert_eq!(f.encode().unwrap(), b">030400020032\r\n");
    }

    #[test]
    fn encode_no_data() {
        let f = Frame::new(Command::RescanBus, DataType::None, vec![]);
        assert_eq!(f.encode().unwrap(), b">0C010000\r\n");
    }

    #[test]
    fn encode_uses_uppercase_hex() {
        let f = Frame::new(Command::SetRgbBacklight, DataType::KeyValue, vec![0xAB, 0xFF]);
        assert_eq!(f.encode().unwrap(), b">13040002ABFF\r\n");
    }

    #[test]
    fn encode_rejects_oversized_payload() {
        let f = Frame::new(Command::DisplayImgData, DataType::MultipleValue, vec![0; MAX_TX_DATA_LEN + 1]);
        assert!(matches!(f.encode(), Err(Error::PayloadTooLarge(1001))));
    }

    #[test]
    fn encode_accepts_max_payload() {
        let f = Frame::new(Command::DisplayImgData, DataType::MultipleValue, vec![0; MAX_TX_DATA_LEN]);
        let line = f.encode().unwrap();
        assert_eq!(&line[5..9], b"03E8");
    }

    #[test]
    fn round_trip() {
        let f = Frame::new(Command::GetDeviceUid, DataType::SingleValue, vec![0xDE, 0xAD, 0xBE, 0xEF]);
        let mut line = f.encode().unwrap();
        line[0] = RESPONSE_START;
        assert_eq!(Frame::decode(&line).unwrap(), f);
    }

    #[test]
    fn decode_accepts_lowercase_and_no_line_end() {
        let f = Frame::decode(b"<0b020002abcd").unwrap();
        assert_eq!(f.cmd, 0x0B);
        assert_eq!(f.data, vec![0xAB, 0xCD]);
    }

    #[test]
    fn decode_rejects_missing_start() {
        assert!(matches!(Frame::decode(b">0C010000"), Err(Error::Malformed(_))));
    }

    #[test]
    fn decode_rejects_empty() {
        assert!(matches!(Frame::decode(b""), Err(Error::Malformed(_))));
        assert!(matches!(Frame::decode(b"\r\n"), Err(Error::Malformed(_))));
    }

    #[test]
    fn decode_rejects_short_header() {
        assert!(matches!(Frame::decode(b"<0C0100"), Err(Error::Malformed(_))));
    }

    #[test]
    fn decode_rejects_bad_hex() {
        assert!(matches!(Frame::decode(b"<0C01000G"), Err(Error::Malformed(_))));
        assert!(matches!(Frame::decode(b"<0C010001ZZ"), Err(Error::Malformed(_))));
    }

    #[test]
    fn decode_rejects_odd_payload() {
        assert!(matches!(Frame::decode(b"<0C010001ABC"), Err(Error::Malformed(_))));
    }

    #[test]
    fn decode_rejects_length_mismatch() {
        assert!(matches!(
            Frame::decode(b"<0702000301"),
            Err(Error::LengthMismatch { declared: 3, actual: 1 })
        ));
        assert!(matches!(
            Frame::decode(b"<070200010101"),
            Err(Error::LengthMismatch { declared: 1, actual: 2 })
        ));
    }

    #[test]
    fn status_ok() {
        let f = Frame::decode(b"<030500020000\r\n").unwrap();
        assert_eq!(f.status().unwrap().unwrap(), Status::Ok);
    }

    #[test]
    fn status_error_codes() {
        let f = Frame::decode(b"<030500020012").unwrap();
        assert_eq!(f.status().unwrap().unwrap(), Status::DeviceOffline);
        let f = Frame::decode(b"<03050002E003").unwrap();
        assert_eq!(f.status().unwrap().unwrap(), Status::BtlInvalidRequest);
        let f = Frame::decode(b"<03050002000A").unwrap();
        assert_eq!(f.status().unwrap().unwrap(), Status::Other(0x000A));
    }

    #[test]
    fn status_none_for_data_reply() {
        let f = Frame::decode(b"<0B020001AA").unwrap();
        assert!(f.status().is_none());
    }

    #[test]
    fn status_four_byte_payload_from_hardware() {
        let f = Frame::decode(b"<0C05000400000000\r\n").unwrap();
        assert_eq!(f.status().unwrap().unwrap(), Status::Ok);
        let f = Frame::decode(b"<0C05000400000012").unwrap();
        assert_eq!(f.status().unwrap().unwrap(), Status::DeviceOffline);
    }

    #[test]
    fn status_rejects_wrong_payload_size() {
        let f = Frame::decode(b"<03050000").unwrap();
        assert!(matches!(f.status(), Some(Err(Error::Malformed(_)))));
        let f = Frame::decode(b"<030500050000000000").unwrap();
        assert!(matches!(f.status(), Some(Err(Error::Malformed(_)))));
    }

    #[test]
    fn status_rejects_code_above_u16() {
        let f = Frame::decode(b"<0305000400010000").unwrap();
        assert!(matches!(f.status(), Some(Err(Error::Malformed(_)))));
    }

    #[test]
    fn status_u16_round_trip() {
        for code in [0x0000u16, 0x0001, 0x000B, 0x0016, 0xE001, 0xE003, 0x1234] {
            assert_eq!(u16::from(Status::from(code)), code);
        }
    }

    #[test]
    fn command_try_from() {
        assert_eq!(Command::try_from(0x22).unwrap(), Command::GetProtocolInfo);
        assert_eq!(Command::try_from(0x13).unwrap(), Command::SetRgbBacklight);
        assert!(Command::try_from(0x1A).is_err());
        assert!(Command::try_from(0xF4).is_err());
    }

    #[test]
    fn data_type_try_from() {
        assert_eq!(DataType::try_from(0x05).unwrap(), DataType::StatusCode);
        assert!(DataType::try_from(0x00).is_err());
        assert!(DataType::try_from(0x06).is_err());
    }
}
