//! Плиточная навигационная сетка: сетка клеток закреплена в нуле мира, каждая плитка хранит
//! геометрию в клетках от своего угла, а индекс — связность плиток.

mod bake;
mod format;
mod map;
mod search;
#[cfg(test)]
mod tests;

pub use bake::{
    NavBakeSummary, TileBlock, TileGeometry, TileSource, TryTileSource, bake_tiles,
    check_flat_tile_index, triangle_tiles, try_bake_tiles,
};
pub use format::{
    NAV_FORMAT_VERSION, NavFile, NavFormatError, NavHeader, verify_nav_file, verify_nav_revision,
};
pub use map::{
    NavMap, NavMapOptions, NavMapStats, NavQueryError, NavRead, NavReadError, NavReader,
};
pub use search::NavPath;

use glam::DVec2;

/// Сторона ядра плитки в клетках.
pub const TILE_CELLS: i64 = 256;
const SIDE: u16 = TILE_CELLS as u16;

/// Допустим ли номер плитки: умноженный на её размер, он точно помещается в `f64`.
fn in_world(tile: [i64; 2]) -> bool {
    tile.iter().all(|value| value.unsigned_abs() < 1 << 44)
}
/// Наибольшая длина входа в клетках: длинная граница делится по сетке такого шага.
const ENTRY_CELLS: u16 = 64;

/// Прямоугольник клеток плитки с высотами углов `(x0,z0) (x1,z0) (x1,z1) (x0,z1)` от основания
/// плитки.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Poly {
    pub min: [u16; 2],
    pub max: [u16; 2],
    pub y: [f32; 4],
}

impl Poly {
    /// Высота поверхности в точке плитки; точка за краем прижимается к нему.
    pub fn height(&self, point: DVec2) -> f64 {
        let ratio = |value: f64, min: u16, max: u16| {
            ((value - f64::from(min)) / f64::from(max - min)).clamp(0.0, 1.0)
        };
        let u = ratio(point.x, self.min[0], self.max[0]);
        let v = ratio(point.y, self.min[1], self.max[1]);
        let [a, b, c, d] = self.y.map(f64::from);
        // Плоская поверхность даёт свою высоту точно.
        let (near, far) = (a + (b - a) * u, d + (c - d) * u);
        near + (far - near) * v
    }

    fn low(&self) -> DVec2 {
        DVec2::new(f64::from(self.min[0]), f64::from(self.min[1]))
    }

    fn high(&self) -> DVec2 {
        DVec2::new(f64::from(self.max[0]), f64::from(self.max[1]))
    }
}

/// Общий отрезок полигонов `a` и `b`; `b` лежит с большей стороны оси `axis` (0 — X, 1 — Z).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Portal {
    pub a: u32,
    pub b: u32,
    pub axis: u8,
    pub line: u16,
    pub start: u16,
    pub end: u16,
}

/// Участок входа, принадлежащий одному полигону.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Edge {
    pub entry: u32,
    pub poly: u32,
    pub start: u16,
    pub end: u16,
}

/// Компонента связности плитки: диапазоны полигонов и входов идут подряд.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TileComponent {
    pub first_poly: u32,
    pub polys: u32,
    pub first_entry: u32,
    pub entries: u32,
    pub first_hop: u32,
}

/// Разобранная плитка. Номера полигонов, компонент и входов — внутри плитки.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct NavTile {
    pub components: Vec<TileComponent>,
    pub polys: Vec<Poly>,
    pub portals: Vec<Portal>,
    /// Участки входов по возрастанию входа, затем начала.
    pub edges: Vec<Edge>,
    /// Для каждого входа и полигона компоненты — порядковый номер портала полигона, ведущего к
    /// входу; [`ARRIVED`] у полигонов самого входа.
    pub hops: Vec<u16>,
    links_start: Vec<u32>,
    links: Vec<u32>,
}

/// Полигон уже касается входа.
pub(crate) const ARRIVED: u16 = u16::MAX;

impl NavTile {
    /// Порталы полигона в порядке таблицы плитки.
    pub fn links(&self, poly: u32) -> &[u32] {
        let range = self.links_start[poly as usize]..self.links_start[poly as usize + 1];
        &self.links[range.start as usize..range.end as usize]
    }

    /// Строит списки порталов полигонов; возвращает `false`, если у полигона их больше, чем
    /// вмещает номер перехода.
    pub fn index_links(&mut self) -> bool {
        let mut start = vec![0_u32; self.polys.len() + 1];
        for portal in &self.portals {
            start[portal.a as usize + 1] += 1;
            start[portal.b as usize + 1] += 1;
        }
        let fits = start.iter().all(|&count| count < u32::from(ARRIVED));
        for index in 1..start.len() {
            start[index] += start[index - 1];
        }
        let mut next = start.clone();
        let mut links = vec![0; self.portals.len() * 2];
        for (index, portal) in self.portals.iter().enumerate() {
            for poly in [portal.a, portal.b] {
                links[next[poly as usize] as usize] = index as u32;
                next[poly as usize] += 1;
            }
        }
        self.links_start = start;
        self.links = links;
        fits
    }

    pub fn component_of(&self, poly: u32) -> u32 {
        self.components
            .partition_point(|component| component.first_poly <= poly) as u32
            - 1
    }

    pub fn entry_edges(&self, entry: u32) -> &[Edge] {
        let start = self.edges.partition_point(|edge| edge.entry < entry);
        let end = self.edges.partition_point(|edge| edge.entry <= entry);
        &self.edges[start..end]
    }

    /// Портал полигона `poly`, ведущий к входу `entry` той же компоненты.
    pub fn hop(&self, poly: u32, entry: u32) -> Option<&Portal> {
        let component = &self.components[self.component_of(poly) as usize];
        let hop = self.hops[component.first_hop as usize
            + (entry - component.first_entry) as usize * component.polys as usize
            + (poly - component.first_poly) as usize];
        (hop != ARRIVED).then(|| &self.portals[self.links(poly)[hop as usize] as usize])
    }

    /// Память разобранной плитки в байтах.
    pub fn memory(&self) -> usize {
        size_of::<Self>()
            + size_of_val(&self.components[..])
            + size_of_val(&self.polys[..])
            + size_of_val(&self.portals[..])
            + size_of_val(&self.edges[..])
            + size_of_val(&self.hops[..])
            + size_of_val(&self.links_start[..])
            + size_of_val(&self.links[..])
    }
}

/// Диапазон байтов файла с хешем содержимого.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Section {
    pub offset: u64,
    pub len: u32,
    pub hash: [u8; 32],
}

impl Section {
    pub fn range(&self) -> std::ops::Range<u64> {
        self.offset..self.offset + u64::from(self.len)
    }
}

/// Плитка в индексе. Плитки упорядочены по `(z, x, base_y)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TileInfo {
    pub x: i64,
    pub z: i64,
    pub base_y: f64,
    pub min_y: f32,
    pub max_y: f32,
    pub nav: Section,
    pub detail: Section,
    pub polys: u32,
    pub first_component: u32,
    pub components: u32,
    pub first_entry: u32,
}

/// Компонента в индексе. `island` одинаков у компонент, между которыми есть путь.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ComponentInfo {
    pub tile: u32,
    pub island: u32,
    pub min: [u16; 2],
    pub max: [u16; 2],
    pub first_entry: u32,
    pub entries: u32,
    pub first_cost: u32,
}

/// Непрерывный отрезок границы плитки, принадлежащий одной компоненте.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct EntryInfo {
    pub component: u32,
    /// 0 — меньшая грань X, 1 — большая грань X, 2 — меньшая грань Z, 3 — большая грань Z.
    pub side: u8,
    pub start: u16,
    pub end: u16,
    /// Высота средней клетки от основания плитки.
    pub y: f32,
}

/// Проход между входами `a` и `b` соседних плиток на клетках `start..end` общей грани; `a` лежит в
/// плитке с меньшей координатой.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Link {
    pub a: u32,
    pub b: u32,
    pub start: u16,
    pub end: u16,
}

/// Индекс файла: всё, что нужно для поиска по проходам без чтения плиток.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct NavIndex {
    pub tiles: Vec<TileInfo>,
    pub components: Vec<ComponentInfo>,
    pub entries: Vec<EntryInfo>,
    pub links: Vec<Link>,
    /// Длины путей между входами компоненты в долях клетки: верхние треугольники матриц.
    pub costs: Vec<u16>,
    links_start: Vec<u32>,
    entry_links: Vec<u32>,
}

/// Долей клетки в единице стоимости.
const COST_SCALE: f64 = 4.0;

impl NavIndex {
    pub fn index_links(&mut self) {
        let mut start = vec![0_u32; self.entries.len() + 1];
        for link in &self.links {
            start[link.a as usize + 1] += 1;
            start[link.b as usize + 1] += 1;
        }
        for index in 1..start.len() {
            start[index] += start[index - 1];
        }
        let mut next = start.clone();
        let mut entry_links = vec![0; self.links.len() * 2];
        for (index, link) in self.links.iter().enumerate() {
            for entry in [link.a, link.b] {
                entry_links[next[entry as usize] as usize] = index as u32;
                next[entry as usize] += 1;
            }
        }
        self.links_start = start;
        self.entry_links = entry_links;
    }

    pub fn links_of(&self, entry: u32) -> impl Iterator<Item = &Link> {
        let range = self.links_start[entry as usize]..self.links_start[entry as usize + 1];
        self.entry_links[range.start as usize..range.end as usize]
            .iter()
            .map(|&link| &self.links[link as usize])
    }

    /// Плитки столбца `(x, z)` по возрастанию высоты.
    pub fn column(&self, x: i64, z: i64) -> std::ops::Range<u32> {
        let start = self.tiles.partition_point(|tile| (tile.z, tile.x) < (z, x));
        let end = self
            .tiles
            .partition_point(|tile| (tile.z, tile.x) <= (z, x));
        start as u32..end as u32
    }

    pub fn tile_of_entry(&self, entry: u32) -> u32 {
        self.components[self.entries[entry as usize].component as usize].tile
    }

    /// Длина пути между входами `a` и `b` одной компоненты в клетках.
    pub fn cost(&self, a: u32, b: u32) -> f64 {
        if a == b {
            return 0.0;
        }
        let component = &self.components[self.entries[a as usize].component as usize];
        let low = a.min(b) - component.first_entry;
        let high = a.max(b) - component.first_entry;
        let index = component.first_cost as usize + triangle_index(low, high, component.entries);
        f64::from(self.costs[index]) / COST_SCALE
    }

    /// Память индекса в байтах.
    pub fn memory(&self) -> usize {
        size_of_val(&self.tiles[..])
            + size_of_val(&self.components[..])
            + size_of_val(&self.entries[..])
            + size_of_val(&self.links[..])
            + size_of_val(&self.costs[..])
            + (self.entries.len() + 1 + self.links.len() * 2) * size_of::<u32>()
    }
}

/// Номер пары `low < high` в верхнем треугольнике матрицы `count × count` без диагонали.
fn triangle_index(low: u32, high: u32, count: u32) -> usize {
    let (low, high, count) = (low as usize, high as usize, count as usize);
    low * (2 * count - low - 1) / 2 + high - low - 1
}

fn triangle_len(count: u32) -> usize {
    let count = count as usize;
    count * count.saturating_sub(1) / 2
}
