use crate::TreeError;
use engine_files::VirtualPath;
use serde::{Deserialize, Serialize};
use std::ops::RangeInclusive;
use toml_edit::visit_mut::VisitMut;

/// Расширение файла дерева без точки.
pub const TREE_EXTENSION: &str = "rvetree";
/// Единственная поддерживаемая версия формата.
pub const TREE_FORMAT_VERSION: u32 = 1;

/// Допустимые диапазоны полей; их же использует [`TreeAsset::validate`].
pub mod limits {
    use std::ops::RangeInclusive;

    pub const FALL_RATE: RangeInclusive<f32> = 0.1..=20.0;
    pub const LEAF_LIFETIME: RangeInclusive<f32> = 0.25..=30.0;
    pub const TRUNK_HEIGHT: RangeInclusive<f32> = 0.0..=60.0;
    /// Наименьшая ненулевая высота: ноль означает куст без ствола.
    pub const TRUNK_MIN_HEIGHT: f32 = 0.2;
    pub const TRUNK_RADIUS: RangeInclusive<f32> = 0.01..=3.0;
    pub const TRUNK_TAPER: RangeInclusive<f32> = 0.0..=0.95;
    pub const TRUNK_BEND: RangeInclusive<f32> = 0.0..=1.0;
    pub const TRUNK_FLARE: RangeInclusive<f32> = 0.0..=2.0;

    pub const BRANCH_LEVELS: usize = 3;
    pub const BRANCH_COUNT: RangeInclusive<u32> = 1..=128;
    pub const BRANCH_POSITION: RangeInclusive<f32> = 0.0..=1.0;
    pub const BRANCH_LENGTH: RangeInclusive<f32> = 0.02..=3.0;
    pub const BRANCH_TIP_LENGTH: RangeInclusive<f32> = 0.05..=3.0;
    pub const BRANCH_RADIUS: RangeInclusive<f32> = 0.05..=0.95;
    pub const BRANCH_ANGLE: RangeInclusive<f32> = 0.0..=150.0;
    pub const BRANCH_UPTURN: RangeInclusive<f32> = -1.0..=1.0;
    pub const BRANCH_BEND: RangeInclusive<f32> = 0.0..=1.0;

    pub const CLUSTER_RADIUS: RangeInclusive<f32> = 0.1..=10.0;
    pub const CLUSTER_FLATTEN: RangeInclusive<f32> = 0.0..=0.7;
    pub const FOLIAGE_START: RangeInclusive<f32> = 0.0..=0.95;
    pub const FOLIAGE_DENSITY: RangeInclusive<f32> = 0.0..=10.0;
    pub const LEAF_SIZE: RangeInclusive<f32> = 0.02..=5.0;
    pub const SIZE_VARIATION: RangeInclusive<f32> = 0.0..=0.9;
    pub const LEAF_TILT: RangeInclusive<f32> = 0.0..=90.0;

    pub const TILE_SIZE: RangeInclusive<f32> = 0.05..=20.0;
    pub const LEAVES_PER_CARD: RangeInclusive<u32> = 1..=64;
    pub const ALPHA_CUTOFF: RangeInclusive<f32> = 0.05..=0.95;
    /// Диапазон цветов, roughness, силы обводки, разброса, просвечивания и ветра.
    pub const UNIT: RangeInclusive<f32> = 0.0..=1.0;
}

/// Способ генерации: плотность сетки, вид карточек и процедурные текстуры.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TreeStyle {
    #[default]
    Realistic,
    Ps1,
}

/// Дерево из файла `.rvetree`. Отсутствующее поле получает значение по умолчанию;
/// отсутствие `[[branches]]` означает дерево без веток.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TreeAsset {
    pub version: u32,
    #[serde(default)]
    pub style: TreeStyle,
    #[serde(default = "default_seed")]
    pub seed: u32,
    #[serde(default)]
    pub trunk: Trunk,
    /// Уровни ветвления: первый растёт из ствола (или из корня куста), следующий — из предыдущего.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub branches: Vec<Branches>,
    #[serde(default)]
    pub foliage: Foliage,
    #[serde(default)]
    pub bark: Bark,
    #[serde(default)]
    pub leaves: Leaves,
    #[serde(default)]
    pub wind: TreeWind,
}

fn default_seed() -> u32 {
    TreeAsset::default().seed
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Trunk {
    /// Метры; 0 — ствола нет, ветки первого уровня растут из начала координат.
    pub height: f32,
    /// Радиус у основания без расширения, метры. У куста — опорный радиус для веток.
    pub radius: f32,
    /// Доля радиуса, которую ствол и ветки теряют к концу.
    pub taper: f32,
    pub bend: f32,
    /// Расширение у корня в долях радиуса.
    pub flare: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Branches {
    /// Число веток на каждом родителе.
    pub count: u32,
    /// Начало и конец участка родителя с ветками в долях его длины; у куста не используются.
    pub start: f32,
    pub end: f32,
    /// Длина в долях длины родителя; у куста без ствола — метры.
    pub length: f32,
    /// Множитель длины у последней ветки участка: меньше 1 даёт конус хвойного дерева.
    pub tip_length: f32,
    /// Радиус в долях радиуса родителя в точке крепления.
    pub radius: f32,
    /// Угол от направления родителя, градусы.
    pub angle: f32,
    /// Загиб вверх (> 0) или вниз (< 0) вдоль ветки.
    pub upturn: f32,
    pub bend: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FoliageLayout {
    /// Шапки на верхушке ствола и на концах веток последнего уровня.
    #[default]
    Clusters,
    /// Карточки вдоль веток последнего уровня и на концах остальных.
    Branches,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Foliage {
    pub layout: FoliageLayout,
    /// Радиус шапки, метры; только для `clusters`.
    pub cluster_radius: f32,
    /// Сплюснутость шапки по вертикали; только для `clusters`.
    pub cluster_flatten: f32,
    /// Голая часть ветки в долях её длины; только для `branches`.
    pub start: f32,
    /// Во сколько слоёв листья покрывают шапку либо ветку; 0 — без листвы.
    pub density: f32,
    /// Длина карточки, метры.
    pub leaf_size: f32,
    pub size_variation: f32,
    /// Подъём карточки над поверхностью шапки либо отклонение от ветки, градусы.
    pub tilt: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Bark {
    /// Линейный RGB; множитель текстуры.
    pub color: [f32; 3],
    pub roughness: f32,
    /// Размер одного повтора текстуры, метры.
    pub tile_size: f32,
    /// Virtual path PNG вместо процедурной коры.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub texture: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub normal_texture: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeafShape {
    #[default]
    Round,
    Oval,
    Pointed,
    Needle,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Leaves {
    pub texture_color: [u8; 3],
    pub falling: bool,
    pub fall_rate: f32,
    pub lifetime: f32,
    pub collisions: bool,
    pub shape: LeafShape,
    /// 1 — карточка с одним листом, больше — веточка (`branches`) или пучок (`clusters`).
    pub per_card: u32,
    /// Линейный RGB верхних наружных листьев; множитель текстуры.
    pub color_light: [f32; 3],
    /// Линейный RGB нижних и внутренних листьев; множитель текстуры.
    pub color_dark: [f32; 3],
    pub color_variation: f32,
    /// Сила тёмной обводки по силуэту листа.
    pub outline: f32,
    pub translucency: f32,
    pub alpha_cutoff: f32,
    /// Virtual path PNG с одной карточкой: основание снизу, кончик сверху.
    /// `shape`, `per_card` и `outline` с ней не используются.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub texture: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct TreeWind {
    /// Изгиб ствола и веток; 1 — около 8–12 % высоты дерева.
    pub sway: f32,
    /// Трепет листьев; 1 — до 15 % длины карточки.
    pub flutter: f32,
}

impl TreeAsset {
    /// Разбирает и проверяет TOML-файл `.rvetree`.
    pub fn parse(source: &str) -> Result<Self, TreeError> {
        #[derive(Deserialize)]
        struct Header {
            version: i64,
        }
        let format = |error: toml::de::Error| TreeError::Format(error.to_string());
        // Версия читается первой: незнакомые поля новой версии не должны заслонять её ошибку.
        let header: Header = toml::from_str(source).map_err(format)?;
        if header.version != i64::from(TREE_FORMAT_VERSION) {
            return Err(TreeError::UnsupportedVersion(header.version));
        }
        let tree: Self = toml::from_str(source).map_err(format)?;
        tree.validate()?;
        Ok(tree)
    }

    /// Проверяет дерево и записывает его в TOML.
    pub fn to_toml(&self) -> Result<String, TreeError> {
        self.validate()?;
        let source = toml::to_string(self).map_err(|error| TreeError::Format(error.to_string()))?;
        let mut document: toml_edit::DocumentMut = source
            .parse()
            .map_err(|error: toml_edit::TomlError| TreeError::Format(error.to_string()))?;
        ShortFloats.visit_document_mut(&mut document);
        Ok(document.to_string())
    }

    /// Проверяет версию, диапазоны и пути. Предел геометрии проверяет [`crate::generate`].
    pub fn validate(&self) -> Result<(), TreeError> {
        if self.version != TREE_FORMAT_VERSION {
            return Err(TreeError::UnsupportedVersion(i64::from(self.version)));
        }
        let Self {
            trunk,
            foliage,
            bark,
            leaves,
            wind,
            ..
        } = self;
        number("trunk.height", trunk.height, limits::TRUNK_HEIGHT)?;
        if trunk.height != 0.0 && trunk.height < limits::TRUNK_MIN_HEIGHT {
            let message = format!(
                "must be 0 (no trunk) or at least {} meters",
                limits::TRUNK_MIN_HEIGHT
            );
            return Err(invalid("trunk.height", message));
        }
        number("trunk.radius", trunk.radius, limits::TRUNK_RADIUS)?;
        number("trunk.taper", trunk.taper, limits::TRUNK_TAPER)?;
        number("trunk.bend", trunk.bend, limits::TRUNK_BEND)?;
        number("trunk.flare", trunk.flare, limits::TRUNK_FLARE)?;

        if self.branches.len() > limits::BRANCH_LEVELS {
            let message = format!("at most {} levels are supported", limits::BRANCH_LEVELS);
            return Err(invalid("branches", message));
        }
        for (level, branch) in self.branches.iter().enumerate() {
            let name = |field: &str| format!("branches[{level}].{field}");
            integer(&name("count"), branch.count, limits::BRANCH_COUNT)?;
            for (field, value, range) in [
                ("start", branch.start, limits::BRANCH_POSITION),
                ("end", branch.end, limits::BRANCH_POSITION),
                ("length", branch.length, limits::BRANCH_LENGTH),
                ("tip_length", branch.tip_length, limits::BRANCH_TIP_LENGTH),
                ("radius", branch.radius, limits::BRANCH_RADIUS),
                ("angle", branch.angle, limits::BRANCH_ANGLE),
                ("upturn", branch.upturn, limits::BRANCH_UPTURN),
                ("bend", branch.bend, limits::BRANCH_BEND),
            ] {
                number(&name(field), value, range)?;
            }
            if branch.start > branch.end {
                return Err(invalid(&name("start"), "must not exceed end".into()));
            }
        }

        number(
            "foliage.cluster_radius",
            foliage.cluster_radius,
            limits::CLUSTER_RADIUS,
        )?;
        number(
            "foliage.cluster_flatten",
            foliage.cluster_flatten,
            limits::CLUSTER_FLATTEN,
        )?;
        number("foliage.start", foliage.start, limits::FOLIAGE_START)?;
        number("foliage.density", foliage.density, limits::FOLIAGE_DENSITY)?;
        number("foliage.leaf_size", foliage.leaf_size, limits::LEAF_SIZE)?;
        number(
            "foliage.size_variation",
            foliage.size_variation,
            limits::SIZE_VARIATION,
        )?;
        number("foliage.tilt", foliage.tilt, limits::LEAF_TILT)?;

        color("bark.color", bark.color)?;
        number("bark.roughness", bark.roughness, limits::UNIT)?;
        number("bark.tile_size", bark.tile_size, limits::TILE_SIZE)?;

        integer("leaves.per_card", leaves.per_card, limits::LEAVES_PER_CARD)?;
        number("leaves.fall_rate", leaves.fall_rate, limits::FALL_RATE)?;
        number("leaves.lifetime", leaves.lifetime, limits::LEAF_LIFETIME)?;
        color("leaves.color_light", leaves.color_light)?;
        color("leaves.color_dark", leaves.color_dark)?;
        number(
            "leaves.color_variation",
            leaves.color_variation,
            limits::UNIT,
        )?;
        number("leaves.outline", leaves.outline, limits::UNIT)?;
        number("leaves.translucency", leaves.translucency, limits::UNIT)?;
        number(
            "leaves.alpha_cutoff",
            leaves.alpha_cutoff,
            limits::ALPHA_CUTOFF,
        )?;
        number("wind.sway", wind.sway, limits::UNIT)?;
        number("wind.flutter", wind.flutter, limits::UNIT)?;

        for (field, path) in self.texture_fields() {
            let png = path
                .rsplit_once('.')
                .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("png"));
            if !png || VirtualPath::parse(path).is_err() {
                let message = format!("{path:?} is not a virtual path of a .png file");
                return Err(invalid(field, message));
            }
        }
        Ok(())
    }

    /// Виртуальные пути PNG с ведущим `/`, без повторов, в порядке полей файла.
    pub fn dependencies(&self) -> Vec<String> {
        let mut paths = Vec::new();
        for (_, path) in self.texture_fields() {
            let path = format!("/{}", path.strip_prefix('/').unwrap_or(path));
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
        paths
    }

    fn texture_fields(&self) -> impl Iterator<Item = (&'static str, &str)> {
        [
            ("bark.texture", &self.bark.texture),
            ("bark.normal_texture", &self.bark.normal_texture),
            ("leaves.texture", &self.leaves.texture),
        ]
        .into_iter()
        .filter_map(|(field, path)| Some((field, path.as_deref()?)))
    }
}

/// Записывает `f32` кратчайшей десятичной дробью: `0.19` вместо `0.1899999976158142`.
struct ShortFloats;

impl VisitMut for ShortFloats {
    fn visit_float_mut(&mut self, node: &mut toml_edit::Formatted<f64>) {
        let value = *node.value() as f32;
        // Кратчайшая запись f32 разбирается обратно в то же число.
        if let Ok(short) = value.to_string().parse() {
            *node = toml_edit::Formatted::new(short);
        }
    }
}

fn invalid(field: &str, message: String) -> TreeError {
    TreeError::Invalid {
        field: field.to_owned(),
        message,
    }
}

fn number(field: &str, value: f32, range: RangeInclusive<f32>) -> Result<(), TreeError> {
    // NaN не входит ни в один диапазон.
    if range.contains(&value) {
        return Ok(());
    }
    Err(TreeError::OutOfRange {
        field: field.to_owned(),
        value,
        min: *range.start(),
        max: *range.end(),
    })
}

fn integer(field: &str, value: u32, range: RangeInclusive<u32>) -> Result<(), TreeError> {
    if range.contains(&value) {
        return Ok(());
    }
    let message = format!("must be between {} and {}", range.start(), range.end());
    Err(invalid(field, format!("{message}, got {value}")))
}

fn color(field: &str, value: [f32; 3]) -> Result<(), TreeError> {
    value
        .into_iter()
        .try_for_each(|channel| number(field, channel, limits::UNIT))
}
