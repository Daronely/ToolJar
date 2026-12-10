//! File Converter tool.
//!
//! Two modes in one screen:
//!
//! * **Images** - convert one or many images to PNG, JPEG, WebP, BMP, GIF or
//!   ICO with an optional resize and quality setting, a live preview of the
//!   first image, progress and a per file result list.
//! * **Data files** - JSON to CSV, CSV to JSON, JSON pretty/minified and text
//!   encoding conversion (UTF-8, UTF-16LE, Windows-1252) with a preview of the
//!   result before anything is written.
//!
//! Every conversion runs on a background thread; the UI thread only polls
//! atomics and a channel.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use egui::{ColorImage, RichText, TextureHandle, TextureOptions, Ui};
use image::imageops::FilterType;
use image::{DynamicImage, ExtendedColorType, ImageEncoder};

use crate::registry::Registry;
use crate::theme::{self, palette};
use crate::tool::{Channel, Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;
use crate::util;

const IMAGE_EXTS: [&str; 9] = ["png", "jpg", "jpeg", "webp", "bmp", "gif", "ico", "tif", "tiff"];
const DATA_EXTS: [&str; 8] = ["json", "csv", "tsv", "txt", "log", "xml", "yaml", "yml"];
const MAX_ROWS: usize = 300;
const PREVIEW_CHARS: usize = 20_000;
const MAX_SIDE: u32 = 16_384;

// ------------------------------------------------------------------ enums

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Images,
    Data,
}

impl Default for Mode {
    fn default() -> Self {
        Mode::Images
    }
}

impl Mode {
    fn label(self) -> &'static str {
        match self {
            Mode::Images => "Images",
            Mode::Data => "Data files",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TargetFormat {
    Png,
    Jpeg,
    WebP,
    Bmp,
    Gif,
    Ico,
}

impl Default for TargetFormat {
    fn default() -> Self {
        TargetFormat::Png
    }
}

impl TargetFormat {
    const ALL: [TargetFormat; 6] = [
        TargetFormat::Png,
        TargetFormat::Jpeg,
        TargetFormat::WebP,
        TargetFormat::Bmp,
        TargetFormat::Gif,
        TargetFormat::Ico,
    ];

    fn label(self) -> &'static str {
        match self {
            TargetFormat::Png => "PNG",
            TargetFormat::Jpeg => "JPEG",
            TargetFormat::WebP => "WebP (lossless)",
            TargetFormat::Bmp => "BMP",
            TargetFormat::Gif => "GIF",
            TargetFormat::Ico => "ICO",
        }
    }

    fn ext(self) -> &'static str {
        match self {
            TargetFormat::Png => "png",
            TargetFormat::Jpeg => "jpg",
            TargetFormat::WebP => "webp",
            TargetFormat::Bmp => "bmp",
            TargetFormat::Gif => "gif",
            TargetFormat::Ico => "ico",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DataOp {
    JsonToCsv,
    CsvToJson,
    JsonPretty,
    JsonMinify,
    Encode,
}

impl Default for DataOp {
    fn default() -> Self {
        DataOp::JsonToCsv
    }
}

impl DataOp {
    const ALL: [DataOp; 5] = [
        DataOp::JsonToCsv,
        DataOp::CsvToJson,
        DataOp::JsonPretty,
        DataOp::JsonMinify,
        DataOp::Encode,
    ];

    fn label(self) -> &'static str {
        match self {
            DataOp::JsonToCsv => "JSON to CSV",
            DataOp::CsvToJson => "CSV to JSON",
            DataOp::JsonPretty => "JSON to pretty JSON",
            DataOp::JsonMinify => "JSON to minified JSON",
            DataOp::Encode => "Text encoding conversion",
        }
    }

    fn description(self) -> &'static str {
        match self {
            DataOp::JsonToCsv => "Expects an array of objects or an array of arrays. Nested values are written as compact JSON.",
            DataOp::CsvToJson => "The first row is used as the header. Numbers, true, false and null are detected automatically.",
            DataOp::JsonPretty => "Reformats the document with indentation, output is UTF-8.",
            DataOp::JsonMinify => "Removes every optional space from the document, output is UTF-8.",
            DataOp::Encode => "Reads the file with the source encoding and writes it with the destination encoding.",
        }
    }

    /// Extension of the produced file, or `None` to keep the source extension.
    fn ext(self) -> Option<&'static str> {
        match self {
            DataOp::JsonToCsv => Some("csv"),
            DataOp::CsvToJson => Some("json"),
            DataOp::JsonPretty | DataOp::JsonMinify => Some("json"),
            DataOp::Encode => None,
        }
    }

    fn tag(self) -> &'static str {
        match self {
            DataOp::JsonToCsv => "csv",
            DataOp::CsvToJson => "json",
            DataOp::JsonPretty => "pretty",
            DataOp::JsonMinify => "minified",
            DataOp::Encode => "converted",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Utf8,
    Utf16Le,
    Windows1252,
}

impl Default for Encoding {
    fn default() -> Self {
        Encoding::Utf8
    }
}

impl Encoding {
    const ALL: [Encoding; 3] = [Encoding::Utf8, Encoding::Utf16Le, Encoding::Windows1252];

    fn label(self) -> &'static str {
        match self {
            Encoding::Utf8 => "UTF-8",
            Encoding::Utf16Le => "UTF-16 LE",
            Encoding::Windows1252 => "Windows-1252",
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Encoding::Utf8 => "utf8",
            Encoding::Utf16Le => "utf16le",
            Encoding::Windows1252 => "cp1252",
        }
    }
}

// ----------------------------------------------------------------- state

#[derive(Clone)]
struct ImgOptions {
    format: TargetFormat,
    width: u32,
    height: u32,
    keep_aspect: bool,
    quality: u8,
}

struct ImageResult {
    src: PathBuf,
    dst: PathBuf,
    result: Result<u64, String>,
}

enum ImgMsg {
    Item(ImageResult),
    Done { ok: usize, failed: usize, cancelled: bool },
}

struct PreviewImage {
    width: u32,
    height: u32,
    image: ColorImage,
}

struct Preview {
    result: Result<PreviewImage, String>,
}

struct DataResult {
    src: PathBuf,
    dst: PathBuf,
    result: Result<u64, String>,
}

enum DataMsg {
    Item(DataResult),
    Done { ok: usize, failed: usize, cancelled: bool },
}

struct DataPreview {
    text: Result<String, String>,
    out: PathBuf,
}

#[derive(Default)]
pub struct FileConverter {
    mode: Mode,

    // --- image mode ---
    images: Vec<PathBuf>,
    format: TargetFormat,
    resize_enabled: bool,
    resize_w: u32,
    resize_h: u32,
    keep_aspect: bool,
    quality: u8,
    out_dir: Option<PathBuf>,
    overwrite: bool,
    img_results: Vec<ImageResult>,
    img_summary: Option<String>,
    img_running: bool,
    img_channel: Option<Channel<ImgMsg>>,
    img_cancel: Arc<AtomicBool>,
    img_done: Arc<AtomicU64>,
    img_total: Arc<AtomicU64>,
    preview_job: Job<Preview>,
    preview_for: Option<PathBuf>,
    preview_tex: Option<TextureHandle>,
    preview_meta: Option<(u32, u32)>,
    preview_err: Option<String>,

    // --- data mode ---
    data_files: Vec<PathBuf>,
    data_op: DataOp,
    src_enc: Encoding,
    dst_enc: Encoding,
    write_bom: bool,
    data_out_dir: Option<PathBuf>,
    data_results: Vec<DataResult>,
    data_summary: Option<String>,
    data_running: bool,
    data_channel: Option<Channel<DataMsg>>,
    data_cancel: Arc<AtomicBool>,
    data_done: Arc<AtomicU64>,
    data_total: Arc<AtomicU64>,
    data_preview_job: Job<DataPreview>,
    data_preview_for: Option<(PathBuf, DataOp, Encoding, Encoding, bool)>,
    data_preview: Option<DataPreview>,
}

// ------------------------------------------------------------ image logic

fn build_preview(path: &Path) -> Preview {
    let result = match image::open(path) {
        Ok(img) => {
            let (w, h) = (img.width(), img.height());
            let small = img.thumbnail(512, 512);
            let (sw, sh) = (small.width().max(1), small.height().max(1));
            let rgba = small.to_rgba8();
            let image = ColorImage::from_rgba_unmultiplied([sw as usize, sh as usize], rgba.as_raw());
            Ok(PreviewImage { width: w, height: h, image })
        }
        Err(e) => Err(format!("{e}")),
    };
    Preview { result }
}

fn target_image_path(src: &Path, format: TargetFormat, out_dir: Option<&Path>) -> PathBuf {
    let dir = match out_dir {
        Some(d) => d.to_path_buf(),
        None => src.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from(".")),
    };
    let stem = src
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "image".to_string());
    let mut out = dir.join(format!("{stem}.{}", format.ext()));
    if out == src {
        out = dir.join(format!("{stem}-converted.{}", format.ext()));
    }
    out
}

fn fit_ico(w: u32, h: u32) -> (u32, u32) {
    if w <= 256 && h <= 256 {
        return (w.max(1), h.max(1));
    }
    let scale = 256.0 / (w.max(h) as f32);
    (
        (w as f32 * scale).round().clamp(1.0, 256.0) as u32,
        (h as f32 * scale).round().clamp(1.0, 256.0) as u32,
    )
}

fn apply_resize(img: DynamicImage, opts: &ImgOptions) -> DynamicImage {
    let (ow, oh) = (img.width(), img.height());
    if ow == 0 || oh == 0 {
        return img;
    }
    let (w, h) = (opts.width, opts.height);
    if w == 0 && h == 0 {
        return img;
    }
    let (tw, th) = if w > 0 && h > 0 {
        if opts.keep_aspect {
            let scale = (w as f64 / ow as f64).min(h as f64 / oh as f64);
            ((ow as f64 * scale).round().max(1.0) as u32, (oh as f64 * scale).round().max(1.0) as u32)
        } else {
            (w, h)
        }
    } else if w > 0 {
        let scale = w as f64 / ow as f64;
        (w, (oh as f64 * scale).round().max(1.0) as u32)
    } else {
        let scale = h as f64 / oh as f64;
        ((ow as f64 * scale).round().max(1.0) as u32, h)
    };
    let tw = tw.clamp(1, MAX_SIDE);
    let th = th.clamp(1, MAX_SIDE);
    if (tw, th) == (ow, oh) {
        return img;
    }
    img.resize_exact(tw, th, FilterType::Lanczos3)
}

fn encode_image(img: &DynamicImage, format: TargetFormat, quality: u8) -> Result<Vec<u8>, String> {
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return Err("The image has a zero width or height".to_string());
    }
    let mut buf: Vec<u8> = Vec::new();
    match format {
        TargetFormat::Png => {
            let mut cursor = Cursor::new(Vec::new());
            img.write_to(&mut cursor, image::ImageFormat::Png)
                .map_err(|e| format!("PNG encoding failed: {e}"))?;
            buf = cursor.into_inner();
        }
        TargetFormat::Jpeg => {
            let rgb = img.to_rgb8();
            let encoder =
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality.clamp(1, 100));
            encoder
                .write_image(rgb.as_raw(), w, h, ExtendedColorType::Rgb8)
                .map_err(|e| format!("JPEG encoding failed: {e}"))?;
        }
        TargetFormat::WebP => {
            let rgba = img.to_rgba8();
            let encoder = image::codecs::webp::WebPEncoder::new_lossless(&mut buf);
            encoder
                .write_image(rgba.as_raw(), w, h, ExtendedColorType::Rgba8)
                .map_err(|e| format!("WebP encoding failed: {e}"))?;
        }
        TargetFormat::Bmp => {
            let rgb = img.to_rgb8();
            let mut encoder = image::codecs::bmp::BmpEncoder::new(&mut buf);
            encoder
                .encode(rgb.as_raw(), w, h, ExtendedColorType::Rgb8)
                .map_err(|e| format!("BMP encoding failed: {e}"))?;
        }
        TargetFormat::Gif => {
            let rgba = img.to_rgba8();
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut buf);
            encoder
                .encode(rgba.as_raw(), w, h, ExtendedColorType::Rgba8)
                .map_err(|e| format!("GIF encoding failed: {e}"))?;
        }
        TargetFormat::Ico => {
            let (iw, ih) = fit_ico(w, h);
            let small = if (iw, ih) != (w, h) {
                img.resize_exact(iw, ih, FilterType::Lanczos3)
            } else {
                img.clone()
            };
            let rgba = small.to_rgba8();
            let frame = image::codecs::ico::IcoFrame::as_png(rgba.as_raw(), iw, ih, ExtendedColorType::Rgba8)
                .map_err(|e| format!("ICO frame failed: {e}"))?;
            image::codecs::ico::IcoEncoder::new(&mut buf)
                .encode_images(&[frame])
                .map_err(|e| format!("ICO encoding failed: {e}"))?;
        }
    }
    if buf.is_empty() {
        return Err("The encoder produced no data".to_string());
    }
    Ok(buf)
}

fn convert_image(src: &Path, dst: &Path, opts: &ImgOptions, overwrite: bool) -> Result<u64, String> {
    if src == dst {
        return Err("Source and destination are the same file".to_string());
    }
    if !overwrite && dst.exists() {
        return Err("Destination already exists, enable overwrite to replace it".to_string());
    }
    let img = image::open(src).map_err(|e| format!("Cannot read image: {e}"))?;
    let img = apply_resize(img, opts);
    let bytes = encode_image(&img, opts.format, opts.quality)?;
    if let Some(parent) = dst.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    std::fs::write(dst, &bytes).map_err(|e| format!("Cannot write file: {e}"))?;
    Ok(bytes.len() as u64)
}

// ------------------------------------------------------------- data logic

const CP1252_HIGH: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

fn cp1252_decode(byte: u8) -> char {
    if (0x80..=0x9F).contains(&byte) {
        CP1252_HIGH[(byte - 0x80) as usize]
    } else {
        byte as char
    }
}

fn cp1252_encode(c: char) -> Option<u8> {
    let u = c as u32;
    if u < 0x80 || (0xA0..=0xFF).contains(&u) {
        return Some(u as u8);
    }
    for (i, mapped) in CP1252_HIGH.iter().enumerate() {
        if *mapped == c {
            return Some(0x80 + i as u8);
        }
    }
    None
}

fn decode_text(bytes: &[u8], enc: Encoding) -> Result<String, String> {
    match enc {
        Encoding::Utf8 => {
            let body = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) { &bytes[3..] } else { bytes };
            String::from_utf8(body.to_vec()).map_err(|e| format!("Not valid UTF-8: {e}"))
        }
        Encoding::Utf16Le => {
            let body = if bytes.starts_with(&[0xFF, 0xFE]) { &bytes[2..] } else { bytes };
            if body.len() % 2 != 0 {
                return Err("The file has an odd number of bytes, it is not UTF-16 LE".to_string());
            }
            let mut units = Vec::with_capacity(body.len() / 2);
            for pair in body.chunks_exact(2) {
                units.push(u16::from_le_bytes([pair[0], pair[1]]));
            }
            String::from_utf16(&units).map_err(|e| format!("Not valid UTF-16 LE: {e}"))
        }
        Encoding::Windows1252 => Ok(bytes.iter().map(|b| cp1252_decode(*b)).collect()),
    }
}

fn encode_text(text: &str, enc: Encoding, bom: bool) -> Result<Vec<u8>, String> {
    match enc {
        Encoding::Utf8 => {
            let mut out = Vec::with_capacity(text.len() + 3);
            if bom {
                out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
            }
            out.extend_from_slice(text.as_bytes());
            Ok(out)
        }
        Encoding::Utf16Le => {
            let mut out = Vec::with_capacity(text.len() * 2 + 2);
            out.extend_from_slice(&[0xFF, 0xFE]);
            for unit in text.encode_utf16() {
                out.extend_from_slice(&unit.to_le_bytes());
            }
            Ok(out)
        }
        Encoding::Windows1252 => {
            let mut out = Vec::with_capacity(text.len());
            for c in text.chars() {
                match cp1252_encode(c) {
                    Some(b) => out.push(b),
                    None => {
                        return Err(format!(
                            "The character '{c}' cannot be represented in Windows-1252"
                        ))
                    }
                }
            }
            Ok(out)
        }
    }
}

fn parse_csv(text: &str, delim: char) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
        } else if c == '"' {
            in_quotes = true;
        } else if c == delim {
            row.push(std::mem::take(&mut field));
        } else if c == '\n' {
            row.push(std::mem::take(&mut field));
            rows.push(std::mem::take(&mut row));
        } else if c == '\r' {
            // ignored, the following \n closes the row
        } else {
            field.push(c);
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

fn csv_cell(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => String::new(),
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn csv_escape(cell: &str, delim: char) -> String {
    if cell.contains(delim) || cell.contains('"') || cell.contains('\n') || cell.contains('\r') {
        format!("\"{}\"", cell.replace('"', "\"\""))
    } else {
        cell.to_string()
    }
}

fn json_to_csv(value: &serde_json::Value) -> Result<String, String> {
    let mut out = String::new();
    match value {
        serde_json::Value::Array(items) => {
            if items.is_empty() {
                return Ok(String::new());
            }
            if items.iter().all(|v| v.is_object()) {
                let mut headers: Vec<String> = Vec::new();
                for item in items {
                    if let Some(map) = item.as_object() {
                        for key in map.keys() {
                            if !headers.iter().any(|h| h == key) {
                                headers.push(key.clone());
                            }
                        }
                    }
                }
                for (i, h) in headers.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&csv_escape(h, ','));
                }
                out.push('\n');
                for item in items {
                    let map = item.as_object().ok_or_else(|| "Expected objects".to_string())?;
                    for (i, h) in headers.iter().enumerate() {
                        if i > 0 {
                            out.push(',');
                        }
                        let cell = map.get(h).map(csv_cell).unwrap_or_default();
                        out.push_str(&csv_escape(&cell, ','));
                    }
                    out.push('\n');
                }
            } else if items.iter().all(|v| v.is_array()) {
                for item in items {
                    let cells: Vec<String> = item
                        .as_array()
                        .map(|a| a.iter().map(csv_cell).collect())
                        .unwrap_or_default();
                    for (i, cell) in cells.iter().enumerate() {
                        if i > 0 {
                            out.push(',');
                        }
                        out.push_str(&csv_escape(cell, ','));
                    }
                    out.push('\n');
                }
            } else {
                return Err("Expected an array of objects or an array of arrays".to_string());
            }
        }
        serde_json::Value::Object(map) => {
            for (i, key) in map.keys().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&csv_escape(key, ','));
            }
            out.push('\n');
            for (i, value) in map.values().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&csv_escape(&csv_cell(value), ','));
            }
            out.push('\n');
        }
        _ => return Err("Expected a JSON array or object at the top level".to_string()),
    }
    Ok(out)
}

fn guess_json_value(cell: &str) -> serde_json::Value {
    let trimmed = cell.trim();
    if trimmed.is_empty() {
        return serde_json::Value::String(String::new());
    }
    if trimmed == "true" {
        return serde_json::Value::Bool(true);
    }
    if trimmed == "false" {
        return serde_json::Value::Bool(false);
    }
    if trimmed == "null" {
        return serde_json::Value::Null;
    }
    if let Ok(n) = trimmed.parse::<i64>() {
        return serde_json::Value::from(n);
    }
    if let Ok(f) = trimmed.parse::<f64>() {
        if f.is_finite() {
            return serde_json::Value::from(f);
        }
    }
    serde_json::Value::String(cell.to_string())
}

fn csv_to_json(text: &str) -> Result<String, String> {
    let rows = parse_csv(text, ',');
    if rows.is_empty() {
        return Ok("[]".to_string());
    }
    let header = rows[0].clone();
    let mut out: Vec<serde_json::Value> = Vec::new();
    for row in rows.iter().skip(1) {
        if row.len() == 1 && row[0].trim().is_empty() {
            continue;
        }
        let mut map = serde_json::Map::new();
        for (i, name) in header.iter().enumerate() {
            let cell = row.get(i).cloned().unwrap_or_default();
            map.insert(name.clone(), guess_json_value(&cell));
        }
        out.push(serde_json::Value::Object(map));
    }
    serde_json::to_string_pretty(&serde_json::Value::Array(out)).map_err(|e| format!("{e}"))
}

/// Runs the conversion in memory: returns the produced text and the bytes
/// that would be written to disk.
fn run_data(
    bytes: &[u8],
    op: DataOp,
    src_enc: Encoding,
    dst_enc: Encoding,
    bom: bool,
) -> Result<(String, Vec<u8>), String> {
    let text = match op {
        DataOp::Encode => decode_text(bytes, src_enc)?,
        _ => decode_text(bytes, Encoding::Utf8)?,
    };
    let out_text = match op {
        DataOp::JsonToCsv => {
            let value: serde_json::Value =
                serde_json::from_str(&text).map_err(|e| format!("Invalid JSON: {e}"))?;
            json_to_csv(&value)?
        }
        DataOp::CsvToJson => csv_to_json(&text)?,
        DataOp::JsonPretty => {
            let value: serde_json::Value =
                serde_json::from_str(&text).map_err(|e| format!("Invalid JSON: {e}"))?;
            serde_json::to_string_pretty(&value).map_err(|e| format!("{e}"))?
        }
        DataOp::JsonMinify => {
            let value: serde_json::Value =
                serde_json::from_str(&text).map_err(|e| format!("Invalid JSON: {e}"))?;
            serde_json::to_string(&value).map_err(|e| format!("{e}"))?
        }
        DataOp::Encode => text.clone(),
    };
    let target = if op == DataOp::Encode { dst_enc } else { Encoding::Utf8 };
    let out_bytes = encode_text(&out_text, target, bom && target != Encoding::Windows1252)?;
    Ok((out_text, out_bytes))
}

fn target_data_path(src: &Path, op: DataOp, dst_enc: Encoding, out_dir: Option<&Path>) -> PathBuf {
    let dir = match out_dir {
        Some(d) => d.to_path_buf(),
        None => src.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from(".")),
    };
    let stem = src
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "file".to_string());
    let ext = match op.ext() {
        Some(e) => e.to_string(),
        None => src
            .extension()
            .map(|e| e.to_string_lossy().to_string())
            .unwrap_or_else(|| "txt".to_string()),
    };
    let mut out = dir.join(format!("{stem}.{ext}"));
    if out == src {
        let tag = if op == DataOp::Encode { dst_enc.tag() } else { op.tag() };
        out = dir.join(format!("{stem}-{tag}.{ext}"));
    }
    out
}

fn convert_data(
    src: &Path,
    dst: &Path,
    op: DataOp,
    src_enc: Encoding,
    dst_enc: Encoding,
    bom: bool,
    overwrite: bool,
) -> Result<u64, String> {
    if src == dst {
        return Err("Source and destination are the same file".to_string());
    }
    if !overwrite && dst.exists() {
        return Err("Destination already exists, enable overwrite to replace it".to_string());
    }
    let bytes = std::fs::read(src).map_err(|e| format!("Cannot read file: {e}"))?;
    let (_, out) = run_data(&bytes, op, src_enc, dst_enc, bom)?;
    if let Some(parent) = dst.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    std::fs::write(dst, &out).map_err(|e| format!("Cannot write file: {e}"))?;
    Ok(out.len() as u64)
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push_str("\n... preview truncated ...");
    out
}

/// Accent button that can be disabled.
fn action_button(ui: &mut Ui, enabled: bool, label: &str) -> egui::Response {
    let p = palette();
    let text = if enabled { p.on_accent } else { p.faint };
    let fill = if enabled { p.accent } else { p.input };
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).color(text))
            .fill(fill)
            .stroke(egui::Stroke::NONE)
            .rounding(theme::rounding(theme::radius())),
    )
}

// --------------------------------------------------------------- tool impl

impl FileConverter {
    fn poll_channels(&mut self, ctx: &mut ToolCtx) {
        let msgs: Vec<ImgMsg> = self.img_channel.as_mut().map(|c| c.drain()).unwrap_or_default();
        let img_finished = self.img_channel.as_ref().map(|c| c.is_finished()).unwrap_or(false);
        for msg in msgs {
            match msg {
                ImgMsg::Item(item) => self.img_results.push(item),
                ImgMsg::Done { ok, failed, cancelled } => {
                    self.img_summary = Some(if cancelled {
                        format!("Cancelled: {ok} converted, {failed} failed")
                    } else {
                        format!("Finished: {ok} converted, {failed} failed")
                    });
                    if failed > 0 {
                        ctx.toasts.warning(format!("{failed} image(s) could not be converted"));
                    } else if cancelled {
                        ctx.toasts.info("Image conversion cancelled");
                    } else {
                        ctx.toasts.success(format!("{ok} image(s) converted"));
                    }
                }
            }
        }
        if img_finished {
            self.img_channel = None;
            self.img_running = false;
        }

        let msgs: Vec<DataMsg> = self.data_channel.as_mut().map(|c| c.drain()).unwrap_or_default();
        let data_finished = self.data_channel.as_ref().map(|c| c.is_finished()).unwrap_or(false);
        for msg in msgs {
            match msg {
                DataMsg::Item(item) => self.data_results.push(item),
                DataMsg::Done { ok, failed, cancelled } => {
                    self.data_summary = Some(if cancelled {
                        format!("Cancelled: {ok} converted, {failed} failed")
                    } else {
                        format!("Finished: {ok} converted, {failed} failed")
                    });
                    if failed > 0 {
                        ctx.toasts.warning(format!("{failed} file(s) could not be converted"));
                    } else if cancelled {
                        ctx.toasts.info("Data conversion cancelled");
                    } else {
                        ctx.toasts.success(format!("{ok} file(s) converted"));
                    }
                }
            }
        }
        if data_finished {
            self.data_channel = None;
            self.data_running = false;
        }
    }

    fn ensure_image_preview(&mut self, egui: &egui::Context) {
        let first = self.images.first().cloned();
        if self.preview_job.is_running() {
            return;
        }
        if self.preview_for == first {
            return;
        }
        self.preview_for = first.clone();
        self.preview_tex = None;
        self.preview_meta = None;
        self.preview_err = None;
        let Some(path) = first else { return };
        self.preview_job = Job::spawn(egui, move || build_preview(&path));
    }

    fn ensure_data_preview(&mut self, egui: &egui::Context) {
        let first = self.data_files.first().cloned();
        let key = first.as_ref().map(|p| {
            (p.clone(), self.data_op, self.src_enc, self.dst_enc, self.write_bom)
        });
        if self.data_preview_job.is_running() {
            return;
        }
        if self.data_preview_for == key {
            return;
        }
        self.data_preview_for = key.clone();
        self.data_preview = None;
        let Some((path, op, src_enc, dst_enc, bom)) = key else { return };
        let out = target_data_path(&path, op, dst_enc, self.data_out_dir.as_deref());
        self.data_preview_job = Job::spawn(egui, move || {
            let result = match std::fs::read(&path) {
                Ok(bytes) => run_data(&bytes, op, src_enc, dst_enc, bom).map(|(text, _)| clip(&text, PREVIEW_CHARS)),
                Err(e) => Err(format!("Cannot read file: {e}")),
            };
            DataPreview { text: result, out }
        });
    }

    fn start_image_conversion(&mut self, egui: &egui::Context) {
        if self.images.is_empty() {
            return;
        }
        let opts = ImgOptions {
            format: self.format,
            width: if self.resize_enabled { self.resize_w } else { 0 },
            height: if self.resize_enabled { self.resize_h } else { 0 },
            keep_aspect: self.keep_aspect,
            quality: self.quality,
        };
        let jobs: Vec<(PathBuf, PathBuf)> = self
            .images
            .iter()
            .map(|src| (src.clone(), target_image_path(src, opts.format, self.out_dir.as_deref())))
            .collect();
        let (tx, channel) = Channel::new();
        self.img_channel = Some(channel);
        self.img_results.clear();
        self.img_summary = None;
        self.img_running = true;
        self.img_cancel = Arc::new(AtomicBool::new(false));
        self.img_done = Arc::new(AtomicU64::new(0));
        self.img_total = Arc::new(AtomicU64::new(jobs.len() as u64));
        let cancel = self.img_cancel.clone();
        let done = self.img_done.clone();
        let overwrite = self.overwrite;
        let ctx = egui.clone();
        std::thread::spawn(move || {
            let mut ok = 0usize;
            let mut failed = 0usize;
            let mut cancelled = false;
            for (src, dst) in jobs {
                if cancel.load(Ordering::Relaxed) {
                    cancelled = true;
                    break;
                }
                let result = convert_image(&src, &dst, &opts, overwrite);
                if result.is_ok() {
                    ok += 1;
                } else {
                    failed += 1;
                }
                done.fetch_add(1, Ordering::Relaxed);
                let _ = tx.send(ImgMsg::Item(ImageResult { src, dst, result }));
                ctx.request_repaint();
            }
            let _ = tx.send(ImgMsg::Done { ok, failed, cancelled });
            ctx.request_repaint();
        });
    }

    fn start_data_conversion(&mut self, egui: &egui::Context) {
        if self.data_files.is_empty() {
            return;
        }
        let op = self.data_op;
        let src_enc = self.src_enc;
        let dst_enc = self.dst_enc;
        let bom = self.write_bom;
        let overwrite = self.overwrite;
        let jobs: Vec<(PathBuf, PathBuf)> = self
            .data_files
            .iter()
            .map(|src| (src.clone(), target_data_path(src, op, dst_enc, self.data_out_dir.as_deref())))
            .collect();
        let (tx, channel) = Channel::new();
        self.data_channel = Some(channel);
        self.data_results.clear();
        self.data_summary = None;
        self.data_running = true;
        self.data_cancel = Arc::new(AtomicBool::new(false));
        self.data_done = Arc::new(AtomicU64::new(0));
        self.data_total = Arc::new(AtomicU64::new(jobs.len() as u64));
        let cancel = self.data_cancel.clone();
        let done = self.data_done.clone();
        let ctx = egui.clone();
        std::thread::spawn(move || {
            let mut ok = 0usize;
            let mut failed = 0usize;
            let mut cancelled = false;
            for (src, dst) in jobs {
                if cancel.load(Ordering::Relaxed) {
                    cancelled = true;
                    break;
                }
                let result = convert_data(&src, &dst, op, src_enc, dst_enc, bom, overwrite);
                if result.is_ok() {
                    ok += 1;
                } else {
                    failed += 1;
                }
                done.fetch_add(1, Ordering::Relaxed);
                let _ = tx.send(DataMsg::Item(DataResult { src, dst, result }));
                ctx.request_repaint();
            }
            let _ = tx.send(DataMsg::Done { ok, failed, cancelled });
            ctx.request_repaint();
        });
    }

    // ------------------------------------------------------------- drawing

    fn file_list(ui: &mut Ui, files: &[PathBuf], empty_icon: &str, empty_title: &str, empty_hint: &str) {
        let p = palette();
        if files.is_empty() {
            ui::empty_state(ui, empty_icon, empty_title, empty_hint);
            return;
        }
        for path in files.iter().take(MAX_ROWS) {
            ui.horizontal(|ui| {
                crate::icons::show(ui, "file", 14.0, p.faint);
                ui.label(
                    RichText::new(util::truncate_middle(&util::file_name(path), 48))
                        .font(theme::font(13.0, "medium"))
                        .color(p.text),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let parent = path
                        .parent()
                        .map(|d| d.to_string_lossy().to_string())
                        .unwrap_or_default();
                    ui.label(
                        RichText::new(util::truncate_middle(&parent, 42))
                            .font(theme::font(11.0, "medium"))
                            .color(p.faint),
                    );
                });
            });
        }
        if files.len() > MAX_ROWS {
            ui.label(
                RichText::new(format!("and {} more", files.len() - MAX_ROWS))
                    .font(theme::font(12.0, "medium"))
                    .color(p.faint),
            );
        }
    }

    fn result_table(ui: &mut Ui, rows: &[(PathBuf, PathBuf, Result<u64, String>)], id: &str) {
        let p = palette();
        if rows.is_empty() {
            return;
        }
        egui::Grid::new(id)
            .num_columns(3)
            .striped(true)
            .min_col_width(70.0)
            .show(ui, |ui| {
                for title in ["Source", "Output", "Status"] {
                    ui.label(RichText::new(title).font(theme::font(11.0, "semibold")).color(p.faint));
                }
                ui.end_row();
                for (src, dst, result) in rows.iter().take(MAX_ROWS) {
                    ui.label(
                        RichText::new(util::truncate_middle(&util::file_name(src), 34))
                            .font(theme::font(12.0, "medium"))
                            .color(p.text),
                    );
                    ui.label(
                        RichText::new(util::truncate_middle(&util::file_name(dst), 34))
                            .font(theme::font(12.0, "medium"))
                            .color(p.muted),
                    );
                    match result {
                        Ok(bytes) => {
                            ui::badge(ui, &format!("OK  {}", util::format_bytes(*bytes)), p.success);
                        }
                        Err(err) => {
                            ui.label(RichText::new(util::truncate_middle(err, 60)).font(theme::font(12.0, "medium")).color(p.danger));
                        }
                    }
                    ui.end_row();
                }
            });
    }

    fn images_ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        self.ensure_image_preview(ctx.egui);
        if let Some(preview) = self.preview_job.poll() {
            match preview.result {
                Ok(img) => {
                    let tex = ctx.egui.load_texture("fc_image_preview", img.image, TextureOptions::LINEAR);
                    self.preview_tex = Some(tex);
                    self.preview_meta = Some((img.width, img.height));
                    self.preview_err = None;
                }
                Err(e) => {
                    self.preview_tex = None;
                    self.preview_meta = None;
                    self.preview_err = Some(e);
                }
            }
        }

        let running = self.img_running;

        // --- source ---
        ui::card(ui, |ui| {
            ui::card_title(ui, "Source images");
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if ui::primary_button(ui, "Add images").clicked() {
                    let picked = rfd::FileDialog::new()
                        .set_title("Select images")
                        .add_filter("Images", &IMAGE_EXTS)
                        .pick_files();
                    if let Some(files) = picked {
                        for file in files {
                            if !self.images.iter().any(|p| p == &file) {
                                self.images.push(file);
                            }
                        }
                        self.preview_for = None;
                    }
                }
                if ui::secondary_button(ui, "Add folder").clicked() {
                    if let Some(dir) = rfd::FileDialog::new().set_title("Select a folder").pick_folder() {
                        if let Ok(entries) = std::fs::read_dir(&dir) {
                            let mut found: Vec<PathBuf> = entries
                                .flatten()
                                .map(|e| e.path())
                                .filter(|p| p.is_file() && IMAGE_EXTS.contains(&util::extension(p).as_str()))
                                .collect();
                        found.sort();
                        for file in found {
                            if !self.images.iter().any(|p| p == &file) {
                                self.images.push(file);
                            }
                        }
                        self.preview_for = None;
                        }
                    }
                }
                if ui::secondary_button(ui, "Clear").clicked() {
                    self.images.clear();
                    self.img_results.clear();
                    self.img_summary = None;
                    self.preview_for = None;
                }
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!("{} file(s) selected", self.images.len()))
                    .font(theme::font(12.0, "medium"))
                    .color(p.muted),
            );
            ui.add_space(4.0);
            Self::file_list(ui, &self.images, "image", "No images selected", "Use Add images to pick one or many files");
        });
        ui.add_space(10.0);

        // --- options ---
        ui::card(ui, |ui| {
            ui::card_title(ui, "Output options");
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Target format").color(p.muted));
                let mut format = self.format;
                egui::ComboBox::from_id_salt("fc_format")
                    .selected_text(format.label())
                    .width(180.0)
                    .show_ui(ui, |ui| {
                        for f in TargetFormat::ALL {
                            ui.selectable_value(&mut format, f, f.label());
                        }
                    });
                self.format = format;

                if self.format == TargetFormat::Jpeg || self.format == TargetFormat::WebP {
                    ui.add_space(8.0);
                    ui.label(RichText::new("Quality").color(p.muted));
                    ui.add(egui::Slider::new(&mut self.quality, 1..=100).suffix("%"));
                }
            });
            if self.format == TargetFormat::WebP {
                ui.label(
                    RichText::new("The bundled WebP encoder is lossless, the quality slider does not apply.")
                        .font(theme::font(12.0, "medium"))
                        .color(p.faint),
                );
            }
            ui.add_space(6.0);
            ui::switch_row(ui, "Resize", "Scale the image before it is encoded", &mut self.resize_enabled);
            if self.resize_enabled {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Width").color(p.muted));
                    ui.add(egui::DragValue::new(&mut self.resize_w).range(0..=MAX_SIDE).suffix(" px"));
                    ui.add_space(8.0);
                    ui.label(RichText::new("Height").color(p.muted));
                    ui.add(egui::DragValue::new(&mut self.resize_h).range(0..=MAX_SIDE).suffix(" px"));
                });
                ui::switch_row(ui, "Keep aspect ratio", "Fit inside the given box instead of stretching", &mut self.keep_aspect);
                ui.label(
                    RichText::new("Leave a field at 0 to derive it from the other one.")
                        .font(theme::font(12.0, "medium"))
                        .color(p.faint),
                );
            }
            ui.add_space(6.0);
            ui::soft_separator(ui);
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Output folder").color(p.muted));
                let text = self
                    .out_dir
                    .as_ref()
                    .map(|d| d.to_string_lossy().to_string())
                    .unwrap_or_else(|| "Same folder as the source".to_string());
                ui.label(RichText::new(util::truncate_middle(&text, 60)).color(p.text));
                if ui::secondary_button(ui, "Browse").clicked() {
                    if let Some(dir) = rfd::FileDialog::new().set_title("Select the output folder").pick_folder() {
                        self.out_dir = Some(dir);
                    }
                }
                if self.out_dir.is_some() && ui::secondary_button(ui, "Reset").clicked() {
                    self.out_dir = None;
                }
            });
            ui::switch_row(ui, "Overwrite existing files", "Replace files that already have the target name", &mut self.overwrite);
        });
        ui.add_space(10.0);

        // --- preview ---
        ui::card(ui, |ui| {
            ui::card_title(ui, "Preview");
            ui.add_space(6.0);
            if let Some(tex) = self.preview_tex.clone() {
                let size = tex.size_vec2();
                let max_w = ui.available_width().clamp(120.0, 360.0);
                let scale = (max_w / size.x).min(240.0 / size.y).min(1.0);
                let display = size * scale;
                ui.add(egui::Image::new((tex.id(), size)).fit_to_exact_size(display));
                if let Some((w, h)) = self.preview_meta {
                    ui.label(
                        RichText::new(format!("Original size {w} x {h} px"))
                            .font(theme::font(12.0, "medium"))
                            .color(p.muted),
                    );
                }
            } else if let Some(err) = self.preview_err.clone() {
                ui.label(RichText::new(format!("Preview unavailable: {err}")).color(p.danger));
            } else {
                ui.label(RichText::new("Select an image to see a preview.").color(p.muted));
            }
        });
        ui.add_space(10.0);

        // --- run ---
        ui::card(ui, |ui| {
            ui::card_title(ui, "Convert");
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                let can_run = !self.images.is_empty() && !running;
                if action_button(ui, can_run, "Convert images").clicked() {
                    self.start_image_conversion(ctx.egui);
                }
                if running && ui::secondary_button(ui, "Cancel").clicked() {
                    self.img_cancel.store(true, Ordering::Relaxed);
                }
                if !self.img_results.is_empty() {
                    ui.label(
                        RichText::new(format!("{} result(s)", self.img_results.len()))
                            .font(theme::font(12.0, "medium"))
                            .color(p.muted),
                    );
                }
            });
            if running {
                let done = self.img_done.load(Ordering::Relaxed);
                let total = self.img_total.load(Ordering::Relaxed).max(1);
                ui.add_space(6.0);
                ui::progress_bar(ui, util::percent(done as f64, total as f64) / 100.0, p.accent);
                ui.label(
                    RichText::new(format!("{done} of {total} files"))
                        .font(theme::font(12.0, "medium"))
                        .color(p.muted),
                );
            }
            if let Some(summary) = self.img_summary.clone() {
                ui.add_space(4.0);
                ui.label(RichText::new(summary).color(p.text));
            }
            ui.add_space(6.0);
            Self::result_table(
                ui,
                &self
                    .img_results
                    .iter()
                    .map(|r| (r.src.clone(), r.dst.clone(), r.result.clone()))
                    .collect::<Vec<_>>(),
                "fc_img_results",
            );
        });
    }

    fn data_ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        self.ensure_data_preview(ctx.egui);
        if let Some(preview) = self.data_preview_job.poll() {
            self.data_preview = Some(preview);
        }
        let running = self.data_running;

        ui::card(ui, |ui| {
            ui::card_title(ui, "Source files");
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if ui::primary_button(ui, "Add files").clicked() {
                    let picked = rfd::FileDialog::new()
                        .set_title("Select data files")
                        .add_filter("Data files", &DATA_EXTS)
                        .pick_files();
                    if let Some(files) = picked {
                        for file in files {
                            if !self.data_files.iter().any(|p| p == &file) {
                                self.data_files.push(file);
                            }
                        }
                        self.data_preview_for = None;
                    }
                }
                if ui::secondary_button(ui, "Add folder").clicked() {
                    if let Some(dir) = rfd::FileDialog::new().set_title("Select a folder").pick_folder() {
                        if let Ok(entries) = std::fs::read_dir(&dir) {
                            let mut found: Vec<PathBuf> = entries
                                .flatten()
                                .map(|e| e.path())
                                .filter(|p| p.is_file() && DATA_EXTS.contains(&util::extension(p).as_str()))
                                .collect();
                            found.sort();
                            for file in found {
                                if !self.data_files.iter().any(|p| p == &file) {
                                    self.data_files.push(file);
                                }
                            }
                            self.data_preview_for = None;
                        }
                    }
                }
                if ui::secondary_button(ui, "Clear").clicked() {
                    self.data_files.clear();
                    self.data_results.clear();
                    self.data_summary = None;
                    self.data_preview_for = None;
                }
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!("{} file(s) selected", self.data_files.len()))
                    .font(theme::font(12.0, "medium"))
                    .color(p.muted),
            );
            ui.add_space(4.0);
            Self::file_list(ui, &self.data_files, "file-code", "No files selected", "Use Add files to pick JSON, CSV or text files");
        });
        ui.add_space(10.0);

        ui::card(ui, |ui| {
            ui::card_title(ui, "Conversion");
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Operation").color(p.muted));
                let mut op = self.data_op;
                egui::ComboBox::from_id_salt("fc_data_op")
                    .selected_text(op.label())
                    .width(240.0)
                    .show_ui(ui, |ui| {
                        for candidate in DataOp::ALL {
                            ui.selectable_value(&mut op, candidate, candidate.label());
                        }
                    });
                if op != self.data_op {
                    self.data_op = op;
                }
            });
            ui.label(
                RichText::new(self.data_op.description())
                    .font(theme::font(12.0, "medium"))
                    .color(p.faint),
            );
            if self.data_op == DataOp::Encode {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("From").color(p.muted));
                    let mut src = self.src_enc;
                    egui::ComboBox::from_id_salt("fc_src_enc")
                        .selected_text(src.label())
                        .width(150.0)
                        .show_ui(ui, |ui| {
                            for e in Encoding::ALL {
                                ui.selectable_value(&mut src, e, e.label());
                            }
                        });
                    self.src_enc = src;
                    ui.add_space(8.0);
                    ui.label(RichText::new("To").color(p.muted));
                    let mut dst = self.dst_enc;
                    egui::ComboBox::from_id_salt("fc_dst_enc")
                        .selected_text(dst.label())
                        .width(150.0)
                        .show_ui(ui, |ui| {
                            for e in Encoding::ALL {
                                ui.selectable_value(&mut dst, e, e.label());
                            }
                        });
                    self.dst_enc = dst;
                });
                if self.dst_enc != Encoding::Windows1252 {
                    ui::switch_row(ui, "Write a byte order mark", "Adds a BOM at the start of the output file", &mut self.write_bom);
                }
            }
            ui.add_space(6.0);
            ui::soft_separator(ui);
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Output folder").color(p.muted));
                let text = self
                    .data_out_dir
                    .as_ref()
                    .map(|d| d.to_string_lossy().to_string())
                    .unwrap_or_else(|| "Same folder as the source".to_string());
                ui.label(RichText::new(util::truncate_middle(&text, 60)).color(p.text));
                if ui::secondary_button(ui, "Browse").clicked() {
                    if let Some(dir) = rfd::FileDialog::new().set_title("Select the output folder").pick_folder() {
                        self.data_out_dir = Some(dir);
                        self.data_preview_for = None;
                    }
                }
                if self.data_out_dir.is_some() && ui::secondary_button(ui, "Reset").clicked() {
                    self.data_out_dir = None;
                    self.data_preview_for = None;
                }
            });
            ui::switch_row(ui, "Overwrite existing files", "Replace files that already have the target name", &mut self.overwrite);
        });
        ui.add_space(10.0);

        ui::card(ui, |ui| {
            ui::card_title(ui, "Preview of the first file");
            ui.add_space(6.0);
            match &self.data_preview {
                Some(preview) => {
                    let name = util::file_name(&preview.out);
                    ui.label(
                        RichText::new(format!("Would be written as {name}"))
                            .font(theme::font(12.0, "medium"))
                            .color(p.muted),
                    );
                    ui.add_space(6.0);
                    match &preview.text {
                        Ok(text) => Self::preview_box(ui, "fc_data_preview", text),
                        Err(err) => {
                            ui.label(RichText::new(format!("Cannot convert this file: {err}")).color(p.danger));
                        }
                    }
                }
                None => {
                    ui.label(RichText::new("Select a file to preview the conversion result.").color(p.muted));
                }
            }
        });
        ui.add_space(10.0);

        ui::card(ui, |ui| {
            ui::card_title(ui, "Convert");
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                let can_run = !self.data_files.is_empty() && !running;
                if action_button(ui, can_run, "Convert files").clicked() {
                    self.start_data_conversion(ctx.egui);
                }
                if running && ui::secondary_button(ui, "Cancel").clicked() {
                    self.data_cancel.store(true, Ordering::Relaxed);
                }
            });
            if running {
                let done = self.data_done.load(Ordering::Relaxed);
                let total = self.data_total.load(Ordering::Relaxed).max(1);
                ui.add_space(6.0);
                ui::progress_bar(ui, util::percent(done as f64, total as f64) / 100.0, p.accent);
                ui.label(
                    RichText::new(format!("{done} of {total} files"))
                        .font(theme::font(12.0, "medium"))
                        .color(p.muted),
                );
            }
            if let Some(summary) = self.data_summary.clone() {
                ui.add_space(4.0);
                ui.label(RichText::new(summary).color(p.text));
            }
            ui.add_space(6.0);
            Self::result_table(
                ui,
                &self
                    .data_results
                    .iter()
                    .map(|r| (r.src.clone(), r.dst.clone(), r.result.clone()))
                    .collect::<Vec<_>>(),
                "fc_data_results",
            );
        });
    }

    fn preview_box(ui: &mut Ui, id: &str, text: &str) {
        let p = palette();
        egui::Frame::none()
            .fill(p.input)
            .stroke(egui::Stroke::new(1.0_f32, p.border))
            .rounding(theme::rounding(theme::radius()))
            .inner_margin(egui::Margin::same(10.0))
            .show(ui, |ui| {
                egui::ScrollArea::both()
                    .id_salt(id)
                    .max_height(240.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let mut owned = text.to_string();
                        ui.add(
                            egui::TextEdit::multiline(&mut owned)
                                .font(theme::mono(12.0))
                                .desired_width(f32::INFINITY)
                                .interactive(false)
                                .frame(false),
                        );
                    });
            });
    }
}

impl Tool for FileConverter {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "file-converter",
            "File Converter",
            "Convert images and data files between formats",
            "arrow-right-left",
            Tab::Files,
        )
        .with_keywords(&["convert", "png", "jpg", "webp", "csv", "json"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        self.poll_channels(ctx);

        ui.horizontal_wrapped(|ui| {
            let mut mode = self.mode;
            for candidate in [Mode::Images, Mode::Data] {
                let selected = mode == candidate;
                if ui.selectable_label(selected, candidate.label()).clicked() {
                    mode = candidate;
                }
            }
            self.mode = mode;
        });
        ui.add_space(10.0);

        let mode = self.mode;
        let scroll_id = match mode {
            Mode::Images => "fc_scroll_images",
            Mode::Data => "fc_scroll_data",
        };
        ui::scroll_area(ui, scroll_id, |ui| match mode {
            Mode::Images => self.images_ui(ui, ctx),
            Mode::Data => self.data_ui(ui, ctx),
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(FileConverter::default()));
}
