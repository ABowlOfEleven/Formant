//! Print the shared-mode periods of every active endpoint.
//!
//! The minimum period is the smallest buffer the Windows audio engine can run
//! for a device. It sets how low the round-trip delay can go.

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use formant_audio::client::query_format;
    use formant_audio::com::ComGuard;
    use formant_audio::devices::{device_by_id, enumerator, list, Direction};

    let _com = ComGuard::new()?;
    let e = enumerator()?;
    for (label, direction) in [("capture", Direction::Capture), ("render", Direction::Render)] {
        for info in list(direction)? {
            let device = device_by_id(&e, &info.id)?;
            match query_format(&device) {
                Ok(f) => println!(
                    "{label:7} {:48} {} Hz {} ch  default {} ({:.2} ms)  min {} ({:.2} ms)",
                    info.name,
                    f.sample_rate,
                    f.channels,
                    f.default_period_frames,
                    f.period_ms(f.default_period_frames),
                    f.min_period_frames,
                    f.period_ms(f.min_period_frames),
                ),
                Err(err) => println!("{label:7} {:48} no format: {err}", info.name),
            }
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    println!("periods: Windows only");
}
