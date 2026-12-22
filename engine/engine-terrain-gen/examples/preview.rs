//! Run with --release: preview <grid-side> [settings.rveterraingen] <output.png>.
use engine_terrain::TerrainDesc;
use engine_terrain_gen::{BaseSettings, GeneratorSettings, Grid, Heightmap, prepare};
use std::{fs, io::BufWriter, sync::atomic::AtomicBool, time::Instant};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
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
    let desc = TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
        0,
        "ground",
        "ground.png",
    )]);
    let height_step = desc.height_step;
    let cell = desc.cell_size;
    let p = prepare(settings.clone(), desc, source)?;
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
