//! Run with --release: preview <grid-side> [settings.rveterraingen] <output.png>.
use engine_terrain::TerrainDesc;
use engine_terrain_gen::{BaseSettings, GeneratorSettings, GeoArea, Grid, Heightmap, prepare};
use std::{fs, io::BufWriter, sync::atomic::AtomicBool, time::Instant};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--full") {
        return full(&args[1..]);
    }
    if !(2..=4).contains(&args.len()) {
        return Err("usage: preview <grid-side> [settings-file] <output.png>".into());
    }
    let side = args[0].parse()?;
    let mut settings = if args.len() >= 3 {
        GeneratorSettings::from_toml(&fs::read_to_string(&args[1])?)?
    } else {
        GeneratorSettings::default()
    };
    settings.grid = Some(Grid {
        origin: [0, 0],
        size: [side, side],
    });
    let source = if let BaseSettings::Heightmap(h) = &settings.base {
        let bytes = fs::read(h.path.as_str())?;
        Some(if let Some(size) = h.raw_size {
            Heightmap::from_raw(&bytes, size, h.raw_endian)?
        } else {
            Heightmap::from_png(&bytes)?
        })
    } else {
        None
    };
    let area = match &settings.geo {
        Some(geo) => Some(GeoArea::decode(&fs::read(geo.path.as_str())?)?.into()),
        None => None,
    };
    let desc = TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
        0,
        "ground",
        "ground.png",
    )]);
    let height_step = desc.height_step;
    let cell = desc.cell_size;
    let p = prepare(settings.clone(), desc, source, area)?;
    let cancel = AtomicBool::new(false);
    let threads = std::thread::available_parallelism()?.get();
    let start = Instant::now();
    let draft = p.draft(threads, |_| {}, &cancel)?;
    eprintln!("draft: {:.3}s", start.elapsed().as_secs_f64());
    let coarse = p.continue_coarse(draft, threads, |_| {}, &cancel)?;
    let size = coarse.size();
    let mut flat = 0;
    for z in 1..size[1] - 1 {
        for x in 1..size[0] - 1 {
            let i = z * size[0] + x;
            let dx = (coarse.heights()[i + 1] - coarse.heights()[i - 1]) as f64 / (8.0 * cell);
            let dz = (coarse.heights()[i + size[0]] - coarse.heights()[i - size[0]]) as f64
                / (8.0 * cell);
            if dx * dx + dz * dz < 0.0034906727 * 0.0034906727 {
                flat += 1;
            }
        }
    }
    eprintln!(
        "flat <0.2 degrees: {:.3}%",
        100.0 * flat as f64 / ((size[0] - 2) * (size[1] - 2)) as f64
    );
    eprintln!("coarse: {:.3}s", start.elapsed().as_secs_f64());
    if args.len() == 4 {
        let area = coarse.drainage_area();
        let max = area.iter().copied().fold(1.0_f32, f32::max).ln_1p();
        let pixels: Vec<u8> = area
            .iter()
            .map(|v| (v.ln_1p() / max * 255.0) as u8)
            .collect();
        let size = coarse.size();
        let mut encoder = png::Encoder::new(
            BufWriter::new(fs::File::create(&args[3])?),
            size[0] as u32,
            size[1] as u32,
        );
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header()?.write_image_data(&pixels)?;
    }
    let fine = Instant::now();
    let t = p.tile(&coarse, settings.grid.unwrap(), threads, |_| {}, &cancel)?;
    eprintln!(
        "fine: {:.3}s; total: {:.3}s",
        fine.elapsed().as_secs_f64(),
        start.elapsed().as_secs_f64()
    );
    eprintln!(
        "iterations: {:?}; array estimate: {:.0} MiB",
        p.iterations(),
        (t.heights.len() * 8 + coarse.heights().len() * 36 + (2563_usize * 2563 * 40)) as f64
            / 1048576.0
    );
    let n = side as usize * 256 + 1;
    let mut pixels = vec![0; n * n * 3];
    let min = *t.heights.iter().min().unwrap() as f64;
    let max = *t.heights.iter().max().unwrap() as f64;
    for z in 0..n {
        for x in 0..n {
            let i = (z + 1) * t.size[0] + x + 1;
            let dx = (t.heights[i + 1] - t.heights[i - 1]) as f64 * height_step / (2.0 * cell);
            let dz = (t.heights[i + t.size[0]] - t.heights[i - t.size[0]]) as f64 * height_step
                / (2.0 * cell);
            let light = (0.7 - dx * 0.5 - dz * 0.5) / (1.0 + dx * dx + dz * dz).sqrt();
            let h = (t.heights[i] as f64 - min) / (max - min).max(1.0);
            let shade = (0.25 + light.max(0.0) * 0.75).clamp(0.0, 1.0);
            for (c, color) in [0.38 + h * 0.48, 0.48 + h * 0.32, 0.30 + h * 0.48]
                .into_iter()
                .enumerate()
            {
                pixels[(z * n + x) * 3 + c] = (shade * color * 255.0) as u8;
            }
        }
    }
    let mut encoder = png::Encoder::new(
        BufWriter::new(fs::File::create(
            &args[if args.len() >= 3 { 2 } else { 1 }],
        )?),
        n as u32,
        n as u32,
    );
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(())
}

// Full production path, measured externally for peak resident memory.
fn full(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    use engine_terrain::{TerrainFoliageType, TerrainLayer};
    use engine_terrain_gen::{FoliageRule, LayerRule};
    if args.len() != 3 {
        return Err("usage: preview --full <side> <default|mountains|hills> <layers.png>".into());
    }
    let side: u32 = args[0].parse()?;
    let mut settings = GeneratorSettings {
        grid: Some(Grid {
            origin: [0, 0],
            size: [side, side],
        }),
        ..Default::default()
    };
    if args[1] == "mountains" {
        if let BaseSettings::Noise(n) = &mut settings.base {
            n.ridges = 0.6;
        }
    } else if args[1] == "hills" {
        if let BaseSettings::Noise(n) = &mut settings.base {
            n.amplitude = 60.0;
            n.feature_size = 500.0;
        }
    } else if args[1] != "default" {
        return Err("unknown preset".into());
    }
    settings.foliage = vec![
        FoliageRule {
            r#type: 0,
            slope: [0.0, 25.0],
            coverage: 0.5,
            patch_size: 12.0,
            ..Default::default()
        },
        FoliageRule {
            r#type: 1,
            height: [-1000000.0, 40.0],
            slope: [0.0, 15.0],
            coverage: 0.3,
            patch_size: 20.0,
            ..Default::default()
        },
    ];
    let mut desc = TerrainDesc::new(
        (0..4)
            .map(|id| TerrainLayer::new(id, format!("layer{id}"), "ground.png"))
            .collect(),
    );
    desc.foliage_types = vec![
        TerrainFoliageType::new(0, "grass"),
        TerrainFoliageType::new(1, "flowers"),
    ];
    let threads = std::thread::available_parallelism()?.get();
    let cancel = AtomicBool::new(false);
    let generation_start = Instant::now();
    let initial = prepare(settings.clone(), desc.clone(), None, None)?;
    let coarse = initial.coarse(threads, |_| {}, &cancel)?;
    let min = coarse
        .heights()
        .iter()
        .copied()
        .fold(f32::INFINITY, f32::min) as f64
        + initial.height_offset();
    let max = coarse
        .heights()
        .iter()
        .copied()
        .fold(f32::NEG_INFINITY, f32::max) as f64
        + initial.height_offset();
    let span = max - min;
    eprintln!("height range: {min:.2}..{max:.2}");
    settings.layers = vec![
        LayerRule::default(),
        LayerRule {
            layer: 1,
            height: [-1000000.0, min + span * 0.22],
            height_falloff: span * 0.04,
            noise: 0.12,
            ..Default::default()
        },
        LayerRule {
            layer: 2,
            height: [min + span * 0.72, 1000000.0],
            height_falloff: span * 0.04,
            noise: 0.12,
            ..Default::default()
        },
        LayerRule {
            layer: 3,
            slope: [25.0, 90.0],
            slope_falloff: 4.0,
            noise: 0.12,
            ..Default::default()
        },
    ];
    let p = prepare(settings.clone(), desc, None, None)?;
    let start = Instant::now();
    let mut stage = "chunks";
    let mut mark = start;
    let generated = p.generate_with_chunks(
        Vec::new(),
        Some(&coarse),
        std::thread::available_parallelism()?.get(),
        |v| {
            if v.stage != stage {
                eprintln!("{stage}: {:.3}s", mark.elapsed().as_secs_f64());
                stage = v.stage;
                mark = Instant::now();
            }
        },
        &AtomicBool::new(false),
    )?;
    let terrain = generated.terrain;
    eprintln!(
        "{stage}: {:.3}s; total: {:.3}s",
        mark.elapsed().as_secs_f64(),
        start.elapsed().as_secs_f64()
    );
    eprintln!(
        "generate including coarse: {:.3}s",
        generation_start.elapsed().as_secs_f64()
    );
    for layers in [true, false] {
        let mark = Instant::now();
        let painted = if layers {
            engine_terrain_gen::apply_layers(&terrain, &settings, None, threads, |_| {}, &cancel)?
        } else {
            engine_terrain_gen::apply_foliage(&terrain, &settings, None, threads, |_| {}, &cancel)?
        };
        eprintln!(
            "apply_{}: {:.3}s",
            if layers { "layers" } else { "foliage" },
            mark.elapsed().as_secs_f64()
        );
        drop(painted);
    }
    if args[2] == "-" {
        return Ok(());
    }
    let mut bytes = 0usize;
    for (_, c) in terrain.chunks() {
        bytes += c.encode()?.len();
    }
    eprintln!(
        "encoded total: {bytes}; mean: {:.1}",
        bytes as f64 / terrain.chunks().len() as f64
    );
    let n = side as usize * 256 + 1;
    let colors = [
        [80.0, 135.0, 55.0],
        [210.0, 180.0, 110.0],
        [225.0, 225.0, 220.0],
        [70.0, 70.0, 80.0],
    ];
    let mut pixels = Vec::with_capacity(n * n * 3);
    for z in 0..n {
        for x in 0..n {
            let weights = terrain.layer_weights_at(x as i64, z as i64).unwrap();
            let h = |x: i64, z: i64| {
                terrain
                    .height_q_at(x.clamp(0, n as i64 - 1), z.clamp(0, n as i64 - 1))
                    .unwrap() as f64
                    * terrain.desc().height_step
            };
            let dx = (h(x as i64 + 1, z as i64) - h(x as i64 - 1, z as i64))
                / (2.0 * terrain.desc().cell_size);
            let dz = (h(x as i64, z as i64 + 1) - h(x as i64, z as i64 - 1))
                / (2.0 * terrain.desc().cell_size);
            let shade = 0.25
                + 0.75 * ((0.7 - 0.5 * dx - 0.5 * dz) / (1.0 + dx * dx + dz * dz).sqrt()).max(0.0);
            let rgb: [u8; 3] = std::array::from_fn(|channel| {
                (weights
                    .iter()
                    .map(|w| colors[w.layer_id as usize][channel] * f64::from(w.weight) / 255.0)
                    .sum::<f64>()
                    * shade) as u8
            });
            pixels.extend_from_slice(&rgb);
        }
    }
    let mut encoder = png::Encoder::new(
        BufWriter::new(fs::File::create(&args[2])?),
        n as u32,
        n as u32,
    );
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(())
}
