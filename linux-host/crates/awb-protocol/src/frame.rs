use bytes::{Buf, BufMut, Bytes, BytesMut};
use serde::de::DeserializeOwned;
use serde::Serialize;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const PROTOCOL_MAGIC: u16 = 0x4157; // "AW" - our secret handshake bytes
pub const PROTOCOL_VERSION: u8 = 1;
pub const HEADER_LEN: usize = 18;
pub const MAX_PAYLOAD_LEN: usize = 8 * 1024 * 1024; // 8 MiB cap so nobody OOMs the daemon

pub const FLAG_KEYFRAME: u16 = 0x0001;
pub const FLAG_CODEC_CONFIG: u16 = 0x0002;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MsgType {
    Hello = 0x01,
    Auth = 0x02,
    Capabilities = 0x03,
    ControlReq = 0x04,
    ControlRes = 0x05,
    VideoConfig = 0x06,
    VideoFrame = 0x07,
    Heartbeat = 0x08,
}

impl TryFrom<u8> for MsgType {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x01 => Ok(MsgType::Hello),
            0x02 => Ok(MsgType::Auth),
            0x03 => Ok(MsgType::Capabilities),
            0x04 => Ok(MsgType::ControlReq),
            0x05 => Ok(MsgType::ControlRes),
            0x06 => Ok(MsgType::VideoConfig),
            0x07 => Ok(MsgType::VideoFrame),
            0x08 => Ok(MsgType::Heartbeat),
            other => Err(ProtocolError::UnknownMsgType(other)),
        }
    }
}

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("invalid magic bytes: 0x{0:04x}")]
    InvalidMagic(u16),
    #[error("unsupported protocol version: {0}")]
    UnsupportedVersion(u8),
    #[error("unknown message type: 0x{0:02x}")]
    UnknownMsgType(u8),
    #[error("payload too large: {0} bytes (max {MAX_PAYLOAD_LEN})")]
    PayloadTooLarge(usize),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    pub version: u8,
    pub msg_type: MsgType,
    pub flags: u16,
    pub timestamp_us: u64,
    pub payload_len: u32,
}

impl FrameHeader {
    pub fn encode(&self, dst: &mut [u8; HEADER_LEN]) {
        let mut buf = &mut dst[..];
        buf.put_u16(PROTOCOL_MAGIC);
        buf.put_u8(self.version);
        buf.put_u8(self.msg_type as u8);
        buf.put_u16(self.flags);
        buf.put_u64(self.timestamp_us);
        buf.put_u32(self.payload_len);
    }

    pub fn decode(src: &[u8; HEADER_LEN]) -> Result<Self, ProtocolError> {
        let mut buf = &src[..];
        let magic = buf.get_u16();
        if magic != PROTOCOL_MAGIC {
            return Err(ProtocolError::InvalidMagic(magic));
        }
        let version = buf.get_u8();
        if version != PROTOCOL_VERSION {
            return Err(ProtocolError::UnsupportedVersion(version));
        }
        let msg_type = MsgType::try_from(buf.get_u8())?;
        let flags = buf.get_u16();
        let timestamp_us = buf.get_u64();
        let payload_len = buf.get_u32();
        if payload_len as usize > MAX_PAYLOAD_LEN {
            return Err(ProtocolError::PayloadTooLarge(payload_len as usize));
        }
        Ok(Self {
            version,
            msg_type,
            flags,
            timestamp_us,
            payload_len,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub msg_type: MsgType,
    pub flags: u16,
    pub timestamp_us: u64,
    pub payload: Bytes,
}

impl Packet {
    pub fn new(msg_type: MsgType, flags: u16, timestamp_us: u64, payload: impl Into<Bytes>) -> Self {
        Self {
            msg_type,
            flags,
            timestamp_us,
            payload: payload.into(),
        }
    }

    pub fn json<T: Serialize>(
        msg_type: MsgType,
        timestamp_us: u64,
        value: &T,
    ) -> Result<Self, ProtocolError> {
        let payload = serde_json::to_vec(value)?;
        if payload.len() > MAX_PAYLOAD_LEN {
            return Err(ProtocolError::PayloadTooLarge(payload.len()));
        }
        Ok(Self {
            msg_type,
            flags: 0,
            timestamp_us,
            payload: Bytes::from(payload),
        })
    }

    pub fn parse_json<T: DeserializeOwned>(&self) -> Result<T, ProtocolError> {
        Ok(serde_json::from_slice(&self.payload)?)
    }

    pub fn to_bytes(&self) -> Result<BytesMut, ProtocolError> {
        if self.payload.len() > MAX_PAYLOAD_LEN {
            return Err(ProtocolError::PayloadTooLarge(self.payload.len()));
        }
        let mut out = BytesMut::with_capacity(HEADER_LEN + self.payload.len());
        let header = FrameHeader {
            version: PROTOCOL_VERSION,
            msg_type: self.msg_type,
            flags: self.flags,
            timestamp_us: self.timestamp_us,
            payload_len: self.payload.len() as u32,
        };
        let mut hdr = [0u8; HEADER_LEN];
        header.encode(&mut hdr);
        out.extend_from_slice(&hdr);
        out.extend_from_slice(&self.payload);
        Ok(out)
    }
}

pub async fn read_packet_async<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<Packet, ProtocolError> {
    let mut hdr = [0u8; HEADER_LEN];
    reader.read_exact(&mut hdr).await?;
    let header = FrameHeader::decode(&hdr)?;
    let mut payload = vec![0u8; header.payload_len as usize];
    if !payload.is_empty() {
        reader.read_exact(&mut payload).await?;
    }
    Ok(Packet {
        msg_type: header.msg_type,
        flags: header.flags,
        timestamp_us: header.timestamp_us,
        payload: Bytes::from(payload),
    })
}

pub async fn write_packet_async<W: AsyncWrite + Unpin>(
    writer: &mut W,
    packet: &Packet,
) -> Result<(), ProtocolError> {
    let bytes = packet.to_bytes()?;
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::{ControlCommand, ControlRequest};

    #[tokio::test]
    async fn round_trip_json_packet() {
        let req = ControlRequest {
            id: 42,
            command: ControlCommand::SetZoom { ratio: 2.5 },
        };
        let pkt = Packet::json(MsgType::ControlReq, 123_456, &req).unwrap();
        let raw = pkt.to_bytes().unwrap();

        let mut cursor = std::io::Cursor::new(raw.to_vec());
        let decoded = read_packet_async(&mut cursor).await.unwrap();
        assert_eq!(decoded.msg_type, MsgType::ControlReq);
        assert_eq!(decoded.timestamp_us, 123_456);
        let parsed: ControlRequest = decoded.parse_json().unwrap();
        assert_eq!(parsed, req);
    }

    #[test]
    fn rejects_invalid_magic_and_oversize() {
        let mut hdr = [0u8; HEADER_LEN];
        hdr[0] = 0xDE;
        hdr[1] = 0xAD;
        assert!(matches!(
            FrameHeader::decode(&hdr),
            Err(ProtocolError::InvalidMagic(0xDEAD))
        ));

        let big_hdr = FrameHeader {
            version: PROTOCOL_VERSION,
            msg_type: MsgType::VideoFrame,
            flags: 0,
            timestamp_us: 0,
            payload_len: (MAX_PAYLOAD_LEN as u32) + 1,
        };
        big_hdr.encode(&mut hdr);
        assert!(matches!(
            FrameHeader::decode(&hdr),
            Err(ProtocolError::PayloadTooLarge(_))
        ));
    }
}
