//! Run with --release: preview <grid-side> [settings.rveterraingen] <output.png>.
use engine_terrain::TerrainDesc;
use engine_terrain_gen::{BaseSettings, GeneratorSettings, Grid, Heightmap, prepare};
use std::{fs, io::BufWriter, sync::atomic::AtomicBool, time::Instant};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if !(2..=3).contains(&args.len()) {
        return Err("usage: preview <grid-side> [settings-file] <output.png>".into());
    }
    let side = args[0].parse()?;
    let mut settings = if args.len() == 3 {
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
    let coarse = p.coarse(threads, |_| {}, &cancel)?;
    eprintln!("coarse: {:.3}s", start.elapsed().as_secs_f64());
    let fine = Instant::now();
    let t = p.tile(&coarse, settings.grid.unwrap(), threads, |_| {}, &cancel)?;
    eprintln!(
        "fine: {:.3}s; total: {:.3}s",
        fine.elapsed().as_secs_f64(),
        start.elapsed().as_secs_f64()
    );
    let n = side as usize * 256 + 1;
    let mut pixels = vec![0; n * n];
    for z in 0..n {
        for x in 0..n {
            let i = (z + 1) * t.size[0] + x + 1;
            let dx = (t.heights[i + 1] - t.heights[i - 1]) as f64 * height_step / (2.0 * cell);
            let dz = (t.heights[i + t.size[0]] - t.heights[i - t.size[0]]) as f64 * height_step
                / (2.0 * cell);
            let light = (0.7 - dx * 0.5 - dz * 0.5) / (1.0 + dx * dx + dz * dz).sqrt();
            pixels[z * n + x] = ((0.2 + light.max(0.0) * 0.8).clamp(0.0, 1.0) * 255.0) as u8;
        }
    }
    let mut encoder = png::Encoder::new(
        BufWriter::new(fs::File::create(args.last().unwrap())?),
        n as u32,
        n as u32,
    );
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(())
}
