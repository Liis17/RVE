//! Чтение `.rvenav` диапазонами через ресурсы проекта или архива.

use std::ops::Range;
use std::sync::Arc;

use engine_nav::{NavMap, NavRead, NavReadError, NavReader};
use engine_resources::{ResourceError, ResourceHandle};

use crate::NavSceneError;

struct ResourceReader {
    resources: ResourceHandle,
    path: String,
}

impl NavReader for ResourceReader {
    fn read(&self, range: Range<u64>) -> NavRead {
        let request = self.resources.read_range(&self.path, range);
        Box::pin(async move {
            match request {
                Ok(request) => request.receive().await,
                Err(error) => Err(error),
            }
            .map_err(|error| match error {
                ResourceError::QueueFull => NavReadError::Busy,
                error => NavReadError::Failed(error.to_string()),
            })
        })
    }
}

/// Открывает `.rvenav` по виртуальному пути, как [`crate::open`]. Диапазоны большой сетки читаются
/// в фоне, пока существует [`NavMap`].
pub fn open_resource(
    resources: &ResourceHandle,
    path: &str,
    expected_hash: Option<[u8; 32]>,
) -> Result<NavMap, NavSceneError> {
    let reader = ResourceReader {
        resources: resources.clone(),
        path: path.to_owned(),
    };
    crate::open(Arc::new(reader), expected_hash)
}
