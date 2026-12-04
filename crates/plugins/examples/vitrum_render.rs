//! Renders Vitrum dry to a WAV, for listening and for measuring against the reference.
//!   vitrum_render OUT.wav [sound=NAME] [sr=44100] [block=256] [vel=102] [notes=71:0:3.2,69:3.3:3.6] [ID=VALUE ...]
use aquafire_studio_model::KeysSynth;
use aquafire_studio_plugins::{Event, keys};
use std::collections::BTreeMap;
use std::io::Write;

fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let out = a.first().ok_or("vitrum_render OUT.wav [sound=NAME] [sr=N] [block=N] [vel=N] [notes=KEY:START:LENGTH,...] [ID=VALUE ...]")?;
    let (mut sound, mut sr, mut block, mut vel) = ("Tortuga".to_string(), 44100u32, 256usize, 102u8);
    let mut notes = vec![(71u8, 0.0f32, 3.2f32), (69, 3.3, 3.6), (71, 7.0, 3.2)];
    let mut set = BTreeMap::new();
    for x in &a[1..] {
        let (k, v) = x.split_once('=').ok_or(format!("{x}: ID=VALUE"))?;
        let num = || v.parse::<f32>().map_err(|e| format!("{x}: {e}"));
        match k {
            "sound" => sound = keys::find_sound(KeysSynth::Vitrum, v).ok_or(format!("no sound {v}"))?.id.clone(),
            "sr" => sr = num()? as u32,
            "block" => block = num()? as usize,
            "vel" => vel = num()? as u8,
            "notes" => {
                notes = v.split(',').map(|n| { let p: Vec<f32> = n.split(':').filter_map(|x| x.parse().ok()).collect(); (p[0] as u8, p[1], p[2]) }).collect();
            }
            _ => {
                set.insert(k.to_string(), num()?);
            }
        }
    }
    let mut inst = keys::open(KeysSynth::Vitrum, &sound, &set, sr, true)?;
    let mut ev: Vec<(usize, [u8; 3])> = Vec::new();
    for (k, s, d) in &notes {
        ev.push(((s * sr as f32) as usize, [0x90, *k, vel]));
        ev.push((((s + d) * sr as f32) as usize, [0x80, *k, 0]));
    }
    ev.sort_by_key(|e| e.0);
    let total = ((notes.iter().map(|n| n.1 + n.2).fold(0.0, f32::max) + 4.0) * sr as f32) as usize;
    let (mut l, mut r) = (vec![0.0f32; total], vec![0.0f32; total]);
    let mut at = 0;
    while at < total {
        let n = block.min(total - at);
        let es: Vec<Event> = ev.iter().filter(|e| e.0 >= at && e.0 < at + n).map(|e| Event { at: (e.0 - at) as u32, data: e.1 }).collect();
        inst.run(&es, &mut l[at..at + n], &mut r[at..at + n]);
        at += n;
    }
    let peak = l.iter().chain(&r).fold(0.0f32, |m, x| m.max(x.abs()));
    eprintln!("peak {peak:.3}");
    // 32-bit float WAV, as rendered (no normalising).
    let bytes = (total * 8) as u32;
    let mut f = std::io::BufWriter::new(std::fs::File::create(out).map_err(|e| e.to_string())?);
    let mut h = Vec::new();
    h.extend(b"RIFF");
    h.extend((36 + bytes).to_le_bytes());
    h.extend(b"WAVEfmt ");
    h.extend(16u32.to_le_bytes());
    h.extend(3u16.to_le_bytes());
    h.extend(2u16.to_le_bytes());
    h.extend(sr.to_le_bytes());
    h.extend((sr * 8).to_le_bytes());
    h.extend(8u16.to_le_bytes());
    h.extend(32u16.to_le_bytes());
    h.extend(b"data");
    h.extend(bytes.to_le_bytes());
    f.write_all(&h).map_err(|e| e.to_string())?;
    for (a, b) in l.iter().zip(&r) {
        f.write_all(&a.to_le_bytes()).and_then(|_| f.write_all(&b.to_le_bytes())).map_err(|e| e.to_string())?;
    }
    Ok(())
}
