use crate::config::{AppConfig, TriggerMode};
use crate::error::CoreError;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::io::{Read, Write};

const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum OverlayState {
    #[default]
    Idle,
    Active,
    Pinned,
    Editing,
    Standby,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DaemonCommand {
    Show {
        mode: TriggerMode,
        config: Box<AppConfig>,
    },
    Hide,
    EnterEditMode,
    TogglePin,
    ReloadConfig(Box<AppConfig>),
    TopologyChanged,
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum WorkerEvent {
    Ready,
    StateChanged(OverlayState),
    ConfigUpdated(Box<AppConfig>),
    FatalError(String),
}

pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, msg: &T) -> Result<(), CoreError> {
    let payload =
        serde_json::to_vec(msg).map_err(|e| CoreError::Serialization(e.to_string()))?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(CoreError::Serialization(format!(
            "IPC frame too large: {} bytes",
            payload.len()
        )));
    }
    let len = payload.len() as u32;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(&payload)?;
    writer.flush()?;
    Ok(())
}

pub fn read_frame<R: Read, T: DeserializeOwned>(reader: &mut R) -> Result<T, CoreError> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(CoreError::Serialization(format!(
            "invalid IPC frame length: {len}"
        )));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    serde_json::from_slice(&payload).map_err(|e| CoreError::Serialization(e.to_string()))
}
