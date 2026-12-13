//! List discovered VST3 plugins: `cargo run -p formant-vst3 --example list_plugins [cache file]`

fn main() {
    let cache = std::env::args().nth(1).map(std::path::PathBuf::from);
    let start = std::time::Instant::now();
    let plugins = formant_vst3::scan_cached(cache.as_deref());
    println!("scan took {:.2} s", start.elapsed().as_secs_f32());
    println!("found {} VST3 plugin(s):\n", plugins.len());
    for p in &plugins {
        let kind = if p.is_instrument { "instrument" } else { "effect" };
        println!(
            "  {:<28} [{kind:^10}] {:<10} {}",
            p.name,
            p.vendor,
            p.categories.join("/")
        );
    }
}
