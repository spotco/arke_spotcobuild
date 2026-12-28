// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Generates Arke's icons:
//!
//!   cargo run -p genicon
//!
//! Reads `crates/app/assets/brand/arke-large.png` (large sizes, detailed with Fluent drop shadow)
//! and `arke-small.png` (40 px and below: stronger warm contact contour and drop shadow so the
//! cream wings stay legible on light taskbars and white backgrounds), and writes
//! - `crates/app/assets/brand/arke.ico`: the exe icon (taskbar, title bar, Explorer), multi-size
//! - `crates/app/assets/brand/arke-32.png`: the sidebar mark (16 px at 2x, small design)
//! - `crates/app/assets/brand/arke-96.png`: the About page mark (48 px at 2x)
//! - `installer/wizard-*.bmp`: the installer's images (`installer/arke.iss`) at 100%-200% scaling,
//!   32-bit with transparency so the wizard's light and dark backgrounds show through
//! - `packaging/linux/icons/arke-<size>.png`: the Linux tarball's and packages' icons
//!
//! The outputs are committed; rerun only after changing the source assets.

#![expect(
    clippy::print_stdout,
    clippy::expect_used,
    reason = "command-line tool: prints progress and stops on errors"
)]

use std::path::Path;

use image::imageops::{FilterType, overlay, resize};
use image::{Rgba, RgbaImage};
use resvg::{tiny_skia, usvg};

/// Sizes Windows uses (16/24/32/48 at 100%-300% scaling, plus large icons).
const ICO_SIZES: [u32; 10] = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256];
/// Below this size the small variant is used.
const SMALL_MAX: u32 = 40;

fn render_svg(tree: &usvg::Tree, size: u32) -> RgbaImage {
    let mut pixmap = tiny_skia::Pixmap::new(size, size).expect("pixmap");
    let scale = size as f32 / tree.size().width().max(tree.size().height());
    resvg::render(
        tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let raw = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    RgbaImage::from_raw(size, size, raw).expect("rgba image")
}

/// Multi-step Lanczos3 downscale so small icon sizes (16-32 px) stay crisp without ringing.
fn render_png(source: &RgbaImage, size: u32) -> RgbaImage {
    let mut cur = source.clone();
    while cur.width() > size * 2 && cur.height() > size * 2 {
        cur = resize(
            &cur,
            cur.width() / 2,
            cur.height() / 2,
            FilterType::Lanczos3,
        );
    }
    if cur.width() == size && cur.height() == size {
        cur
    } else {
        resize(&cur, size, size, FilterType::Lanczos3)
    }
}

fn load_source(path: &Path) -> RgbaImage {
    image::open(path).expect("read PNG").into_rgba8()
}

fn write_png(path: &Path, img: &RgbaImage) {
    let icon = ico::IconImage::from_rgba_data(img.width(), img.height(), img.as_raw().clone());
    let file = std::fs::File::create(path).expect("write PNG");
    icon.write_png(file).expect("write PNG");
}

fn main() {
    // Preview: `cargo run -p genicon -- preview <svg|png> <out dir>` writes PNGs at a few taskbar
    // sizes for comparing designs.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("preview") && args.len() == 3 {
        let src_path = Path::new(&args[1]);
        let out = Path::new(&args[2]);
        let is_svg = src_path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("svg"));
        if is_svg {
            let svg = std::fs::read(src_path).expect("read SVG");
            let tree = usvg::Tree::from_data(&svg, &usvg::Options::default()).expect("parse SVG");
            for size in [16, 24, 32, 48, 256] {
                let img = render_svg(&tree, size);
                write_png(&out.join(format!("{size}.png")), &img);
            }
        } else {
            let src = load_source(src_path);
            for size in [16, 24, 32, 48, 256] {
                let img = render_png(&src, size);
                write_png(&out.join(format!("{size}.png")), &img);
            }
        }
        return;
    }

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/app/assets/brand");
    let large = load_source(&root.join("arke-large.png"));
    let small = load_source(&root.join("arke-small.png"));

    let mut dir = ico::IconDir::new(ico::ResourceType::Icon);
    for size in ICO_SIZES {
        let img = render_png(if size <= SMALL_MAX { &small } else { &large }, size);
        let icon = ico::IconImage::from_rgba_data(size, size, img.into_raw());
        dir.add_entry(ico::IconDirEntry::encode(&icon).expect("encode icon"));
    }
    let file = std::fs::File::create(root.join("arke.ico")).expect("write arke.ico");
    dir.write(file).expect("write arke.ico");

    // In-app marks at 2x: the sidebar's 16 px mark uses the small design, the About page's 48 px
    // mark the detailed one.
    for (name, source, size) in [("arke-32.png", &small, 32), ("arke-96.png", &large, 96)] {
        let img = render_png(source, size);
        write_png(&root.join(name), &img);
    }
    installer_images(&large);
    linux_icons(&large);
    println!("generated {}", root.display());
}

/// The icon theme sizes of the Linux tarball and packages (`packaging/linux/bundle.sh`), next to
/// the scalable `arke.svg`; the same sizes Arke's own menu entry writes
/// (`arke_platform::linux::desktop_entry::ICON_SIZES`).
const LINUX_ICON_SIZES: [u32; 3] = [48, 128, 256];

/// `packaging/linux/icons/arke-<size>.png`.
fn linux_icons(large: &RgbaImage) {
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/linux/icons");
    std::fs::create_dir_all(&out).expect("create packaging/linux/icons/");
    for size in LINUX_ICON_SIZES {
        let img = render_png(large, size);
        write_png(&out.join(format!("arke-{size}.png")), &img);
    }
}

/// Inno Setup's scaling steps; its images come in one file per step.
const SCALES: [(u32, &str); 5] = [
    (100, "100"),
    (125, "125"),
    (150, "150"),
    (175, "175"),
    (200, "200"),
];

/// The wizard's images: the mark in the corner of inner pages (55 px at 100%) and the side panel of
/// the first and last page (164x314 at 100%) with the mark near the top.
fn installer_images(large: &RgbaImage) {
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../installer");
    std::fs::create_dir_all(&out).expect("create installer/");
    for (scale, tag) in SCALES {
        let px = |n: u32| n * scale / 100;
        let small = render_png(large, px(55));
        write_bmp(&out.join(format!("wizard-small-{tag}.bmp")), &small);
        let mut panel = RgbaImage::from_pixel(px(164), px(314), Rgba([0, 0, 0, 0]));
        let mark = render_png(large, px(112));
        overlay(&mut panel, &mark, i64::from(px(26)), i64::from(px(56)));
        write_bmp(&out.join(format!("wizard-{tag}.bmp")), &panel);
    }
}

/// A 32-bit bottom-up BMP with straight alpha (`WizardImageAlphaFormat=defined`).
fn write_bmp(path: &Path, img: &RgbaImage) {
    let (w, h) = (img.width(), img.height());
    let rgba = img.as_raw();
    let row = (w * 4) as usize;
    let data_len = row * h as usize;
    let mut bytes = Vec::with_capacity(54 + data_len);
    let file_len = u32::try_from(54 + data_len).expect("fits");
    let w32 = i32::try_from(w).expect("fits");
    let h32 = i32::try_from(h).expect("fits");
    bytes.extend_from_slice(b"BM");
    bytes.extend_from_slice(&file_len.to_le_bytes());
    bytes.extend_from_slice(&[0; 4]);
    bytes.extend_from_slice(&54u32.to_le_bytes());
    bytes.extend_from_slice(&40u32.to_le_bytes());
    bytes.extend_from_slice(&w32.to_le_bytes());
    bytes.extend_from_slice(&h32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&32u16.to_le_bytes());
    bytes.extend_from_slice(&[0; 4]); // BI_RGB
    bytes.extend_from_slice(&u32::try_from(data_len).expect("fits").to_le_bytes());
    bytes.extend_from_slice(&[0; 16]);
    for y in (0..h as usize).rev() {
        for px in rgba[y * row..(y + 1) * row].as_chunks::<4>().0 {
            bytes.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
    }
    std::fs::write(path, bytes).expect("write BMP");
}
