//! Enumerate audio endpoints and show the defaults.
//!
//! Run: `cargo run -p formant-audio --example list_devices`

use formant_audio::com::ComGuard;
use formant_audio::devices::{self, Direction};

fn main() -> anyhow::Result<()> {
    let _com = ComGuard::new()?;

    for (label, direction) in [("CAPTURE (inputs)", Direction::Capture), ("RENDER (outputs)", Direction::Render)] {
        println!("== {label} ==");
        for d in devices::list(direction)? {
            let mark = if d.is_default { "*" } else { " " };
            println!("  {mark} {}", d.name);
            println!("      id: {}", d.id);
        }
    }

    println!("\n== RENDER endpoints, all states ==");
    for (name, state) in devices::list_all_states(Direction::Render)? {
        println!("  [{state:>11}] {name}");
    }

    println!("\n== defaults ==");
    for (label, direction) in [("capture", Direction::Capture), ("render", Direction::Render)] {
        match devices::default_info(direction) {
            Ok(d) => println!("  {label}: {}", d.name),
            Err(e) => println!("  {label}: none ({e})"),
        }
    }

    println!("\n== virtual cable ==");
    let render_names: Vec<String> =
        devices::list(Direction::Render)?.into_iter().map(|d| d.name).collect();
    match devices::detect_cable(&render_names) {
        Some(cable) => println!("  found: {}", cable.name),
        None => println!("  none installed"),
    }
    Ok(())
}
