//! Generates the hicolor icon set (`packaging/linux/icons/hicolor`) from
//! the application icon.
//!
//! ```text
//! cargo run --example gen_hicolor_icons
//! ```

use image::imageops::FilterType;
use std::path::Path;

fn main() {
    let src: &[u8] = include_bytes!("../../public/icon.png");
    let img = image::load_from_memory(src)
        .expect("public/icon.png must decode")
        .to_rgba8();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("packaging/linux/icons/hicolor");
    for size in [
        16u32, 22, 24, 32, 36, 48, 64, 96, 128, 256, 512,
    ] {
        let dir = root.join(format!("{size}x{size}")).join("apps");
        std::fs::create_dir_all(&dir).expect("create icon directory");
        image::imageops::resize(&img, size, size, FilterType::Lanczos3)
            .save(dir.join("com.hhv.reminder.png"))
            .expect("write PNG");
        println!("{}x{}", size, size);
    }
}
