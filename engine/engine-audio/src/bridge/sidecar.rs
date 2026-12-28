//! Background reading of the scene's `.rveacoustics`: the game thread only submits requests and
//! collects their answers.

use crate::acoustic_bake::MAX_FILE_BYTES;
use engine_resources::{
    ResourceError, ResourceErrorKind, ResourceHandle, ResourceRequest, ResourceStat,
};
use std::time::Duration;

/// Bytes of one read request; a large bake does not fill the resource service budget at once.
const READ_BYTES: u64 = 64 * 1024 * 1024;
/// Delay before a failed read starts again; doubles after every failure.
const RETRY_DELAY: Duration = Duration::from_secs(1);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(30);
const MAX_ATTEMPTS: u32 = 5;

enum Request {
    Stat(ResourceRequest<ResourceStat>),
    Read(ResourceRequest<Vec<u8>>),
}

pub(super) enum Progress {
    Pending,
    /// The whole file, or `None` when the scene has no bake.
    Done(Option<Vec<u8>>),
    Failed {
        message: String,
        /// Nothing is read any more; otherwise the read starts again after a delay.
        last: bool,
    },
}

/// One sidecar being read. Dropping it abandons the read.
pub(super) struct SidecarLoad {
    resources: ResourceHandle,
    path: String,
    request: Option<Request>,
    size: Option<u64>,
    bytes: Vec<u8>,
    attempts: u32,
    retry_at: Duration,
}

impl SidecarLoad {
    pub fn new(resources: ResourceHandle, path: String) -> Self {
        Self {
            resources,
            path,
            request: None,
            size: None,
            bytes: Vec::new(),
            attempts: 0,
            retry_at: Duration::ZERO,
        }
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    #[cfg(test)]
    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    pub fn first_failure(&self) -> bool {
        self.attempts == 1
    }

    /// Moves the read forward as far as possible without waiting.
    pub fn poll(&mut self, now: Duration) -> Progress {
        if now < self.retry_at {
            return Progress::Pending;
        }
        loop {
            match self.step() {
                Ok(Some(true)) => return Progress::Done(Some(std::mem::take(&mut self.bytes))),
                Ok(Some(false)) => {}
                Ok(None) => return Progress::Pending,
                Err(error) if error.kind() == ResourceErrorKind::QueueFull => {
                    return Progress::Pending;
                }
                Err(error)
                    if error.kind() == ResourceErrorKind::NotFound && self.size.is_none() =>
                {
                    return Progress::Done(None);
                }
                Err(error) => {
                    let permanent = error.kind() == ResourceErrorKind::BudgetExceeded;
                    self.request = None;
                    self.size = None;
                    self.bytes = Vec::new();
                    self.retry_at = now + (RETRY_DELAY * (1 << self.attempts)).min(MAX_RETRY_DELAY);
                    self.attempts += 1;
                    return Progress::Failed {
                        message: error.to_string(),
                        last: permanent || self.attempts == MAX_ATTEMPTS,
                    };
                }
            }
        }
    }

    /// `Some(true)`: the file is complete; `Some(false)`: moved forward; `None`: must wait.
    fn step(&mut self) -> Result<Option<bool>, ResourceError> {
        match self.request.as_mut() {
            Some(Request::Stat(request)) => {
                let Some(stat) = request.try_receive()? else {
                    return Ok(None);
                };
                self.request = None;
                if stat.size > MAX_FILE_BYTES as u64 {
                    return Err(ResourceError::BudgetExceeded {
                        requested: stat.size,
                        limit: MAX_FILE_BYTES as u64,
                    });
                }
                self.size = Some(stat.size);
            }
            Some(Request::Read(request)) => {
                let Some(bytes) = request.try_receive()? else {
                    return Ok(None);
                };
                self.request = None;
                self.bytes.extend_from_slice(&bytes);
            }
            None => {}
        }
        let read = self.bytes.len() as u64;
        self.request = Some(match self.size {
            None => Request::Stat(self.resources.stat(&self.path)?),
            Some(size) if read >= size => return Ok(Some(true)),
            Some(size) => Request::Read(
                self.resources
                    .read_range(&self.path, read..size.min(read + READ_BYTES))?,
            ),
        });
        Ok(Some(false))
    }
}
