//! Конвертация растровых файлов, которые движок не загружает как текстуры, в PNG.
//! Движок читает текстуры только из PNG (`engine_assets::Assets::load_texture`).

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

/// Расширения, которые редактор умеет перевести в PNG.
const CONVERTIBLE: &[&str] = &["jpg", "jpeg", "exr", "tga", "bmp", "tif", "tiff"];

/// Файл в формате, который движок не загружает, но редактор может перевести в PNG.
pub fn is_convertible(path: &str) -> bool {
    path.rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .is_some_and(|(_, extension)| {
            CONVERTIBLE.contains(&extension.to_ascii_lowercase().as_str())
        })
}

/// Путь PNG рядом с исходным файлом: то же имя с расширением `.png`.
pub fn png_path(path: &str) -> String {
    let (folder, name) = path
        .rsplit_once('/')
        .map_or(("", path), |(folder, name)| (folder, name));
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    if folder.is_empty() {
        format!("{stem}.png")
    } else {
        format!("{folder}/{stem}.png")
    }
}

/// Декодирует `source` и записывает PNG в `target`; существующий файл не перезаписывается.
/// Float-данные (EXR) записываются как есть с обрезкой до [0, 1], без перевода в sRGB:
/// такие файлы обычно содержат normal, roughness и другие linear-карты.
pub fn convert_to_png(source: &Path, target: &Path) -> Result<(), String> {
    let is_exr = source
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exr"));
    let image = if is_exr {
        decode_exr(source)
    } else {
        image::ImageReader::open(source)
            .and_then(|reader| reader.with_guessed_format())
            .map_err(|error| error.to_string())
            .and_then(|reader| reader.decode().map_err(|error| error.to_string()))
    }
    .map_err(|error| format!("{}: {error}", source.display()))?;
    let image = match (image.color().has_alpha(), image.color().has_color()) {
        (true, _) => image::DynamicImage::ImageRgba8(image.to_rgba8()),
        (false, true) => image::DynamicImage::ImageRgb8(image.to_rgb8()),
        (false, false) => image::DynamicImage::ImageLuma8(image.to_luma8()),
    };
    let file =
        File::create_new(target).map_err(|error| format!("{}: {error}", target.display()))?;
    let result = image.write_to(&mut BufWriter::new(file), image::ImageFormat::Png);
    if let Err(error) = result {
        let _ = std::fs::remove_file(target);
        return Err(format!("{}: {error}", target.display()));
    }
    Ok(())
}

/// Первый слой EXR: каналы R, G, B (и A) или одноканальная карта (Y либо единственный канал),
/// как в roughness и displacement из Poly Haven.
fn decode_exr(source: &Path) -> Result<image::DynamicImage, String> {
    let image =
        exr::prelude::read_first_flat_layer_from_file(source).map_err(|error| error.to_string())?;
    let layer = image.layer_data;
    let (width, height) = (layer.size.width(), layer.size.height());
    let channels = &layer.channel_data.list;
    let find = |name: &str| {
        channels.iter().find(|channel| {
            let full = channel.name.to_string();
            full.rsplit('.')
                .next()
                .is_some_and(|short| short.eq_ignore_ascii_case(name))
        })
    };
    let to_u8 = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    let samples = |channel: &exr::prelude::AnyChannel<exr::prelude::FlatSamples>| {
        channel
            .sample_data
            .values_as_f32()
            .map(to_u8)
            .collect::<Vec<_>>()
    };
    let size = |value| u32::try_from(value).map_err(|_| "слишком большое изображение".to_owned());
    let (width, height) = (size(width)?, size(height)?);
    let alpha = find("A").map(samples);
    let color = match (find("R"), find("G"), find("B")) {
        (Some(r), Some(g), Some(b)) => vec![samples(r), samples(g), samples(b)],
        _ => match find("Y").or(if channels.len() == 1 {
            channels.first()
        } else {
            None
        }) {
            Some(gray) => vec![samples(gray)],
            None => {
                let names = channels
                    .iter()
                    .map(|channel| channel.name.to_string())
                    .collect::<Vec<_>>();
                return Err(format!("неподдерживаемые каналы EXR: {}", names.join(", ")));
            }
        },
    };
    let planes = color.into_iter().chain(alpha).collect::<Vec<_>>();
    let pixels = (0..planes[0].len())
        .flat_map(|index| planes.iter().map(move |plane| plane[index]))
        .collect::<Vec<_>>();
    let invalid = || "размер данных EXR не совпадает с изображением".to_owned();
    Ok(match planes.len() {
        1 => image::DynamicImage::ImageLuma8(
            image::GrayImage::from_raw(width, height, pixels).ok_or_else(invalid)?,
        ),
        2 => image::DynamicImage::ImageLumaA8(
            image::GrayAlphaImage::from_raw(width, height, pixels).ok_or_else(invalid)?,
        ),
        3 => image::DynamicImage::ImageRgb8(
            image::RgbImage::from_raw(width, height, pixels).ok_or_else(invalid)?,
        ),
        _ => image::DynamicImage::ImageRgba8(
            image::RgbaImage::from_raw(width, height, pixels).ok_or_else(invalid)?,
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn convertible_formats_are_detected_by_extension_case_insensitively() {
        assert!(is_convertible("textures/wall_diff.JPG"));
        assert!(is_convertible("wall.jpeg"));
        assert!(is_convertible("a.b/wall_nor_gl.exr"));
        assert!(!is_convertible("wall.png"));
        assert!(!is_convertible("sky.hdr"));
        assert!(!is_convertible("jpg"));
    }

    #[test]
    fn png_path_replaces_only_the_extension() {
        assert_eq!(png_path("textures/wall.diff.jpg"), "textures/wall.diff.png");
        assert_eq!(png_path("wall.exr"), "wall.png");
    }

    #[test]
    fn jpeg_and_exr_become_png_that_the_engine_decodes() {
        let dir = std::env::temp_dir().join(format!("rve-convert-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let rgb = image::RgbImage::from_pixel(4, 2, image::Rgb([200, 40, 10]));
        let jpg = dir.join("a.jpg");
        rgb.save(&jpg).unwrap();
        let exr = dir.join("b.exr");
        image::Rgba32FImage::from_pixel(3, 3, image::Rgba([0.5, 2.0, -1.0, 1.0]))
            .save(&exr)
            .unwrap();

        convert_to_png(&jpg, &dir.join("a.png")).unwrap();
        convert_to_png(&exr, &dir.join("b.png")).unwrap();

        let a = engine_assets::decode_png(&std::fs::read(dir.join("a.png")).unwrap()).unwrap();
        assert_eq!((a.width, a.height), (4, 2));
        assert!(
            a.rgba[0].abs_diff(200) < 12 && a.rgba[3] == 255,
            "{:?}",
            &a.rgba[..4]
        );
        let b = engine_assets::decode_png(&std::fs::read(dir.join("b.png")).unwrap()).unwrap();
        assert_eq!((b.width, b.height), (3, 3));
        assert_eq!(&b.rgba[..4], &[128, 255, 0, 255]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn single_channel_exr_becomes_a_grayscale_png() {
        use exr::prelude::*;
        let dir = std::env::temp_dir().join(format!("rve-convert-y-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exr = dir.join("rough.exr");
        let channel = AnyChannel::new("Y", FlatSamples::F32(vec![0.0, 0.25, 1.0, 3.0]));
        let mut channels = SmallVec::new();
        channels.push(channel);
        Image::from_layer(Layer::new(
            (2, 2),
            LayerAttributes::default(),
            Encoding::default(),
            AnyChannels::sort(channels),
        ))
        .write()
        .to_file(&exr)
        .unwrap();

        convert_to_png(&exr, &dir.join("rough.png")).unwrap();

        let png =
            engine_assets::decode_png(&std::fs::read(dir.join("rough.png")).unwrap()).unwrap();
        let red = png.rgba.chunks(4).map(|pixel| pixel[0]).collect::<Vec<_>>();
        assert_eq!(red, [0, 64, 255, 255]);
        assert!(
            png.rgba
                .chunks(4)
                .all(|pixel| pixel[0] == pixel[1] && pixel[1] == pixel[2])
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn existing_png_is_not_overwritten_and_broken_source_leaves_no_file() {
        let dir = std::env::temp_dir().join(format!("rve-convert-keep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let jpg = dir.join("a.jpg");
        image::RgbImage::new(1, 1).save(&jpg).unwrap();
        std::fs::write(dir.join("a.png"), b"keep").unwrap();
        assert!(convert_to_png(&jpg, &dir.join("a.png")).is_err());
        assert_eq!(std::fs::read(dir.join("a.png")).unwrap(), b"keep");

        std::fs::write(dir.join("bad.jpg"), b"not an image").unwrap();
        assert!(convert_to_png(&dir.join("bad.jpg"), &dir.join("bad.png")).is_err());
        assert!(!dir.join("bad.png").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
