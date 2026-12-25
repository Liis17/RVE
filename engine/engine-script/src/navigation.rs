//! Поиск пути для скриптов: один запрос и одни причины отказа для Lua и Rust.

use engine_nav::{PathError, PathResult};
use glam::Vec3;
use rve_sdk::abi::{
    RVE_NAV_INVALID_POINT, RVE_NAV_PATH_TOO_LONG, RVE_NAV_SEARCH_LIMIT, RVE_NAV_START_OFF_MESH,
    RVE_NAV_UNAVAILABLE,
};

use crate::transaction::ScriptTransaction;

/// Почему запрос не вернул путь.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NavFailure {
    /// У сцены нет пригодной сетки, или скрипт ещё создаётся.
    Unavailable,
    Path(PathError),
}

impl NavFailure {
    /// Второе значение `rve.nav.find_path`.
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::Path(PathError::InvalidPoint) => "invalid_point",
            Self::Path(PathError::StartOffMesh) => "start_off_mesh",
            Self::Path(PathError::SearchLimit) => "search_limit",
            Self::Path(PathError::TooManyPoints) => "path_too_long",
        }
    }

    /// Код `RVE_NAV_*` для ABI.
    pub(crate) fn code(self) -> u32 {
        match self {
            Self::Unavailable => RVE_NAV_UNAVAILABLE,
            Self::Path(PathError::InvalidPoint) => RVE_NAV_INVALID_POINT,
            Self::Path(PathError::StartOffMesh) => RVE_NAV_START_OFF_MESH,
            Self::Path(PathError::SearchLimit) => RVE_NAV_SEARCH_LIMIT,
            Self::Path(PathError::TooManyPoints) => RVE_NAV_PATH_TOO_LONG,
        }
    }
}

impl ScriptTransaction {
    /// Ищет путь по сетке текущей сцены. При создании скриптов новой сцены действует ещё прежняя
    /// сетка, поэтому до `on_start` запрос недоступен.
    pub(crate) fn find_path(&self, from: Vec3, to: Vec3) -> Result<PathResult, NavFailure> {
        if !from.is_finite() || !to.is_finite() {
            return Err(NavFailure::Path(PathError::InvalidPoint));
        }
        let graph = self
            .writable()
            .then(|| self.navigation())
            .flatten()
            .ok_or(NavFailure::Unavailable)?;
        graph.find_path(from, to).map_err(NavFailure::Path)
    }
}
