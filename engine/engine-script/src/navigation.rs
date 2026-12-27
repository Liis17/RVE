//! Поиск пути для скриптов: один запрос и одни причины отказа для Lua и Rust.

use std::sync::Arc;

use engine_nav::{NavGraph, NavMap, NavQueryError, PathError, PathResult};
use glam::Vec3;
use rve_sdk::abi::{
    RVE_NAV_INVALID_POINT, RVE_NAV_PATH_TOO_LONG, RVE_NAV_SEARCH_LIMIT, RVE_NAV_START_OFF_MESH,
    RVE_NAV_UNAVAILABLE,
};

use crate::transaction::ScriptTransaction;

/// Сетка текущей сцены.
#[derive(Clone, Debug)]
pub(crate) enum Navigation {
    /// Целиком в памяти, в метрах `f32`.
    Graph(Arc<NavGraph>),
    /// Плитки с точными координатами.
    Map(Arc<NavMap>),
}

/// Почему запрос не вернул путь.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NavFailure {
    /// У сцены нет пригодной сетки, скрипт ещё создаётся, или ответ пока не готов: большая сетка
    /// читается в фоне, и повторный вызов с теми же точками забирает ответ.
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
        let navigation = self
            .writable()
            .then(|| self.navigation())
            .flatten()
            .ok_or(NavFailure::Unavailable)?;
        let map = match navigation {
            Navigation::Graph(graph) => {
                return graph.find_path(from, to).map_err(NavFailure::Path);
            }
            Navigation::Map(map) => map,
        };
        match map.find_path(from.as_dvec3(), to.as_dvec3()) {
            Ok(path) => Ok(PathResult {
                status: path.status,
                points: path.points.iter().map(|point| point.as_vec3()).collect(),
            }),
            Err(NavQueryError::Path(error)) => Err(NavFailure::Path(error)),
            Err(NavQueryError::Unavailable) => Err(NavFailure::Unavailable),
        }
    }
}
