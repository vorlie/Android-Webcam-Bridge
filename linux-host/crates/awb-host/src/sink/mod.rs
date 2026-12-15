pub mod pipewire;
pub mod v4l2;

use anyhow::Result;
use clap::ValueEnum;

use crate::video::I420Frame;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum BackendKind {
    Pipewire,
    V4l2,
    Both,
}

impl std::fmt::Display for BackendKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BackendKind::Pipewire => write!(f, "pipewire"),
            BackendKind::V4l2 => write!(f, "v4l2"),
            BackendKind::Both => write!(f, "both"),
        }
    }
}

pub trait VideoSink: Send {
    fn name(&self) -> &'static str;
    fn push_frame(&mut self, frame: &I420Frame) -> Result<()>;
}

pub struct MultiSink {
    sinks: Vec<Box<dyn VideoSink>>,
}

impl MultiSink {
    pub fn new(sinks: Vec<Box<dyn VideoSink>>) -> Self {
        Self { sinks }
    }
}

impl VideoSink for MultiSink {
    fn name(&self) -> &'static str {
        "multi"
    }

    fn push_frame(&mut self, frame: &I420Frame) -> Result<()> {
        for sink in &mut self.sinks {
            sink.push_frame(frame)?;
        }
        Ok(())
    }
}
