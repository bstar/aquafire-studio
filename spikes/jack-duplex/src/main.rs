//! M0 spike: one JACK client with duplex audio on the Scarlett 2i2, through PipeWire's JACK.
//!
//! Usage: `spike-jack-duplex [--frames N] [--seconds S] [--loopback]`
//!
//! - Requests N frames per period (PipeWire honours it through PIPEWIRE_QUANTUM, set here).
//! - Connects Scarlett capture 1 and 2 to our inputs and our outputs to the Scarlett playback.
//! - Without `--loopback` it passes input 1 straight through (direct monitoring test) and counts xruns.
//! - With `--loopback` it sends a click every half second on output 1 and times its arrival on
//!   input 1, which measures the true round trip. That needs a cable from output 1 to input 1:
//!   turn the monitor volume down first.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).and_then(|v| v.parse::<u64>().ok());
    let frames = arg("--frames").unwrap_or(64);
    let seconds = arg("--seconds").unwrap_or(10);
    let loopback = args.iter().any(|a| a == "--loopback");

    // PipeWire's JACK reads this when the client connects.
    // SAFETY: single-threaded at this point; nothing else reads the environment concurrently.
    unsafe { std::env::set_var("PIPEWIRE_QUANTUM", format!("{frames}/48000")) };

    let (client, status) = jack::Client::new("aquafire-studio-spike", jack::ClientOptions::NO_START_SERVER).expect("JACK client (is PipeWire running?)");
    println!("client up (status {status:?}): {} Hz, {} frames per period ({:.2} ms)", client.sample_rate(), client.buffer_size(), client.buffer_size() as f64 / client.sample_rate() as f64 * 1000.0);

    let in1 = client.register_port("in_1", jack::AudioIn::default()).unwrap();
    let in2 = client.register_port("in_2", jack::AudioIn::default()).unwrap();
    let mut out1 = client.register_port("out_1", jack::AudioOut::default()).unwrap();
    let mut out2 = client.register_port("out_2", jack::AudioOut::default()).unwrap();

    let xruns = Arc::new(AtomicUsize::new(0));
    let peak_milli = Arc::new(AtomicU64::new(0));
    let rt_lat = Arc::new(AtomicU64::new(u64::MAX));
    let got_rt = Arc::new(AtomicBool::new(false));
    let rate = client.sample_rate() as u64;

    // Every measured round trip, in frames (up to 64 of them), written by the audio thread.
    let lats: Arc<Vec<AtomicU64>> = Arc::new((0..64).map(|_| AtomicU64::new(0)).collect());
    let n_lats = Arc::new(AtomicUsize::new(0));
    let floor_milli = Arc::new(AtomicU64::new(0));
    let min_threshold = args.iter().position(|a| a == "--threshold").and_then(|i| args.get(i + 1)).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.01);

    let (peak, lat, got) = (peak_milli.clone(), rt_lat.clone(), got_rt.clone());
    let (lats_rt, n_rt, floor_rt) = (lats.clone(), n_lats.clone(), floor_milli.clone());
    let mut frame_clock: u64 = 0;
    let mut sent_at: Option<u64> = None;
    // Largest input level seen while no click is in flight: the noise floor.
    let mut noise = 0.0f32;
    let window = rate / 20; // a click must come back within 50 ms
    let process = jack::contrib::ClosureProcessHandler::new(move |_: &jack::Client, ps: &jack::ProcessScope| -> jack::Control {
        let i1 = in1.as_slice(ps);
        let i2 = in2.as_slice(ps);
        let o1 = out1.as_mut_slice(ps);
        let o2 = out2.as_mut_slice(ps);
        let n = i1.len() as u64;
        let mut p = 0.0f32;
        for (k, (a, b)) in i1.iter().zip(i2.iter()).enumerate() {
            p = p.max(a.abs()).max(b.abs());
            if loopback {
                let t = frame_clock + k as u64;
                // A 4-sample click every half second, starting after one second, on BOTH
                // headphone channels (a mono cable from the headphone jack carries only one).
                let phase = t % (rate / 2);
                let click = if t >= rate && phase < 4 { 0.9 } else { 0.0 };
                if t >= rate && phase == 0 {
                    sent_at = Some(t);
                }
                o1[k] = click;
                o2[k] = click;
                match sent_at {
                    Some(s) => {
                        let threshold = (noise * 4.0).max(min_threshold);
                        if t > s && a.abs() > threshold {
                            let d = t - s;
                            lat.store(d, Ordering::Relaxed);
                            got.store(true, Ordering::Relaxed);
                            let i = n_rt.fetch_add(1, Ordering::Relaxed);
                            if i < lats_rt.len() {
                                lats_rt[i].store(d, Ordering::Relaxed);
                            }
                            sent_at = None;
                        } else if t - s > window {
                            sent_at = None;
                        }
                    }
                    None => {
                        // Only the quiet gap counts as noise: the first second, or 250–490 ms
                        // after a click, well clear of the returning click and its ringing.
                        let quiet = t < rate || (phase > rate / 4 && phase < rate / 2 - rate / 100);
                        if quiet {
                            noise = noise.max(a.abs());
                            floor_rt.store((noise * 1000.0) as u64, Ordering::Relaxed);
                        }
                    }
                }
            } else {
                o1[k] = *a;
                o2[k] = *a;
            }
        }
        frame_clock += n;
        let pm = (p * 1000.0) as u64;
        if pm > peak.load(Ordering::Relaxed) {
            peak.store(pm, Ordering::Relaxed);
        }
        jack::Control::Continue
    });

    struct Notes {
        xruns: Arc<AtomicUsize>,
    }
    impl jack::NotificationHandler for Notes {
        fn xrun(&mut self, _: &jack::Client) -> jack::Control {
            self.xruns.fetch_add(1, Ordering::Relaxed);
            jack::Control::Continue
        }
    }

    let active = client.activate_async(Notes { xruns: xruns.clone() }, process).expect("activate");
    let c = active.as_client();

    let scarlett = |flags: jack::PortFlags| c.ports(Some("Scarlett"), Some("32 bit float mono audio"), flags);
    // Match the hardware inputs by name ("Input 1", "Input 2"), not by position.
    // HiFi profile: "Input 1 …:capture_MONO". Pro Audio profile: one node with capture_AUX0/AUX1.
    let all_caps: Vec<String> = scarlett(jack::PortFlags::IS_OUTPUT).into_iter().filter(|p| p.contains("capture")).collect();
    let mut caps: Vec<String> = all_caps.iter().filter(|p| p.contains("Input ")).cloned().collect();
    if caps.is_empty() {
        caps = all_caps.clone();
    }
    caps.sort();
    let plays: Vec<String> = scarlett(jack::PortFlags::IS_INPUT).into_iter().filter(|p| p.contains("playback")).collect();
    println!("Scarlett capture ports: {caps:?}");
    println!("Scarlett playback ports: {plays:?}");
    let me = c.name().to_string();
    for (src, dst) in caps.iter().take(2).zip([format!("{me}:in_1"), format!("{me}:in_2")]) {
        println!("  connect {src} -> {dst}: {:?}", c.connect_ports_by_name(src, &dst));
    }
    for (src, dst) in [format!("{me}:out_1"), format!("{me}:out_2")].iter().zip(plays.iter()) {
        println!("  connect {src} -> {dst}: {:?}", c.connect_ports_by_name(src, dst));
    }

    std::thread::sleep(Duration::from_millis(500));
    let ms = |f: u32| f as f64 / rate as f64 * 1000.0;
    for name in caps.iter().take(1) {
        if let Some(p) = c.port_by_name(name) {
            let Ok((lo, hi)) = p.get_latency_range(jack::LatencyType::Capture) else { continue };
            println!("reported capture latency {name}: {lo}–{hi} frames ({:.2}–{:.2} ms)", ms(lo), ms(hi));
        }
    }
    for name in plays.iter().take(1) {
        if let Some(p) = c.port_by_name(name) {
            let Ok((lo, hi)) = p.get_latency_range(jack::LatencyType::Playback) else { continue };
            println!("reported playback latency {name}: {lo}–{hi} frames ({:.2}–{:.2} ms)", ms(lo), ms(hi));
        }
    }

    println!("running {seconds} s ({})…", if loopback { "loopback round-trip" } else { "input 1 passthrough" });
    std::thread::sleep(Duration::from_secs(seconds));
    println!("buffer now {} frames; xruns {}; input peak {:.3}", c.buffer_size(), xruns.load(Ordering::Relaxed), peak_milli.load(Ordering::Relaxed) as f64 / 1000.0);
    if loopback {
        let floor = floor_milli.load(Ordering::Relaxed) as f64 / 1000.0;
        let n = n_lats.load(Ordering::Relaxed).min(lats.len());
        let sent = (seconds.saturating_sub(1) * 2) as usize;
        if got_rt.load(Ordering::Relaxed) && n > 0 {
            let arrival: Vec<u64> = lats.iter().take(n).map(|a| a.load(Ordering::Relaxed)).collect();
            let mut v = arrival.clone();
            v.sort_unstable();
            let to_ms = |f: u64| f as f64 / rate as f64 * 1000.0;
            let (min, med, max) = (v[0], v[v.len() / 2], v[v.len() - 1]);
            println!("noise floor {floor:.4}; clicks heard {n} of ~{sent}");
            println!("each click in arrival order (frames): {arrival:?}");
            println!("measured round trip: min {min} / median {med} / max {max} frames = {:.2} / {:.2} / {:.2} ms", to_ms(min), to_ms(med), to_ms(max));
            let _ = rt_lat.load(Ordering::Relaxed);
        } else {
            println!("noise floor {floor:.4}; no click came back within 50 ms.");
            println!("check: cable from the headphone (or line) output into Input 1, headphone volume up a little, Input 1 gain not at zero.");
            println!("if the noise floor is high, pass a larger --threshold (default 0.01).");
        }
    }
    active.deactivate().ok();
}
