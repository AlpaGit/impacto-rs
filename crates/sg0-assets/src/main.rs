//! `sg0-assets`: decode the images, character sprites and audio of STEINS;GATE 0 (Steam).
//!
//! ```text
//! sg0-assets check <USRDIR> [--threads N]
//! sg0-assets png <archive.mpk> <name> <out.png>
//! sg0-assets chara <USRDIR> <name> <face>[:<mouth>] <out.png>
//! ```

mod check;

use std::fs::File;
use std::io::{BufReader, BufWriter, Read};
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use impacto_assets::{CharaLayout, Dds, Expression, RgbaImage, decode_png_into};
use impacto_io::MpkArchive;

type Archive = MpkArchive<BufReader<File>>;

const USAGE: &str = "usage:
  sg0-assets check <USRDIR> [--threads N]
  sg0-assets png <archive.mpk> <name> <out.png>
  sg0-assets chara <USRDIR> <name> <face>[:<mouth>] <out.png>";

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_target(false)
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["check", dir] => check::run(Path::new(dir), None),
        ["check", dir, "--threads", threads] => check::run(
            Path::new(dir),
            Some(threads.parse().context("bad thread count")?),
        ),
        ["png", archive, name, out] => export(Path::new(archive), name, Path::new(out)),
        ["chara", dir, name, expression, out] => {
            chara(Path::new(dir), name, expression, Path::new(out))
        }
        _ => bail!("{USAGE}"),
    }
}

fn open(path: &Path) -> Result<Archive> {
    let file = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    MpkArchive::open(BufReader::new(file))
        .with_context(|| format!("invalid archive {}", path.display()))
}

/// Reads the entry named `name` into `buf`, replacing its content.
fn read_named(mpk: &mut Archive, name: &str, buf: &mut Vec<u8>) -> Result<()> {
    let index = mpk
        .find_by_name(name)
        .with_context(|| format!("no file named {name:?} in the archive"))?;
    read_into(mpk, index, buf)
}

/// Reads entry `index` into `buf`, reusing its allocation.
fn read_into(mpk: &mut Archive, index: usize, buf: &mut Vec<u8>) -> Result<()> {
    buf.clear();
    mpk.open_entry(index)?.read_to_end(buf)?;
    Ok(())
}

/// Decodes a PNG or DDS file, chosen by its extension.
fn decode_image(name: &str, data: &[u8], out: &mut RgbaImage) -> Result<()> {
    let extension = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    if extension.eq_ignore_ascii_case("png") {
        decode_png_into(data, out)?;
    } else if extension.eq_ignore_ascii_case("dds") {
        Dds::parse(data)?.decode_into(out)?;
    } else {
        bail!("{name:?} is neither a .png nor a .dds file");
    }
    Ok(())
}

fn export(archive: &Path, name: &str, out: &Path) -> Result<()> {
    let mut mpk = open(archive)?;
    let mut data = Vec::new();
    read_named(&mut mpk, name, &mut data)?;
    let mut image = RgbaImage::new();
    let start = Instant::now();
    decode_image(name, &data, &mut image).with_context(|| format!("cannot decode {name}"))?;
    let decoded = start.elapsed();
    write_png(out, &image)?;
    tracing::info!(
        "{name}: {}x{} decoded in {decoded:.2?}, written to {}",
        image.width(),
        image.height(),
        out.display()
    );
    Ok(())
}

fn chara(dir: &Path, name: &str, expression: &str, out: &Path) -> Result<()> {
    let stem = name.strip_suffix(".png").unwrap_or(name);
    let expression = parse_expression(expression)?;
    let mut mpk = open(&dir.join("chara.mpk"))?;
    let mut data = Vec::new();
    read_named(&mut mpk, &format!("{stem}_.lay"), &mut data)?;
    let layout = CharaLayout::parse(&data).with_context(|| format!("{stem}_.lay"))?;
    read_named(&mut mpk, &format!("{stem}.png"), &mut data)?;

    let start = Instant::now();
    let mut sheet = RgbaImage::new();
    decode_png_into(&data, &mut sheet).with_context(|| format!("{stem}.png"))?;
    let decoded = start.elapsed();
    let mut image = RgbaImage::new();
    let origin = match layout.compose(&sheet, expression, &mut image) {
        Ok(origin) => origin,
        Err(err) => {
            let faces: Vec<u16> = layout.faces().collect();
            return Err(err).with_context(|| format!("{stem} has faces {faces:?}"));
        }
    };
    let composed = start.elapsed() - decoded;
    write_png(out, &image)?;
    tracing::info!(
        "{stem} face {} mouth {}: sheet decoded in {decoded:.2?}, composed in {composed:.2?}, \
         {}x{} image with its top-left corner at ({}, {}) from the anchor, written to {}",
        expression.face,
        expression.mouth,
        image.width(),
        image.height(),
        origin.x,
        origin.y,
        out.display()
    );
    Ok(())
}

fn parse_expression(text: &str) -> Result<Expression> {
    let (face, mouth) = text.split_once(':').unwrap_or((text, "0"));
    Ok(Expression {
        face: face
            .parse()
            .with_context(|| format!("bad face number {face:?}"))?,
        mouth: mouth
            .parse()
            .with_context(|| format!("bad mouth frame {mouth:?}"))?,
    })
}

fn write_png(path: &Path, image: &RgbaImage) -> Result<()> {
    let file = File::create(path).with_context(|| format!("cannot create {}", path.display()))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), image.width(), image.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(image.pixels())?;
    writer.finish()?;
    Ok(())
}
