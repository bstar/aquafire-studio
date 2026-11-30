//! Measures a kit mix against a drum recording offline, the way the `match_kit` command does,
//! from a part's kept raw mics (`~/.cache/aquafire-studio/drums/raw_….f32`), so many mixes can be tried
//! quickly: `kit_match RAW.f32 SONG.json RECORDING.wav [MIX.json …]`. Each MIX.json is a kit mix
//! as in the song file (the drum track's `midi.mix`); with none, the song's own mix is used.
//! `FROM`/`TO` (bars) limit it; `GAIN` (dB) replaces the track's fader; `OUT=dir` keeps each
//! mix as a WAV.
use aquafire_studio_analysis::kitmatch::{Stereo, compare};
use std::io::Read;

fn raw(file: &str) -> (Vec<String>, Vec<Vec<f32>>) {
    let mut r = std::io::BufReader::with_capacity(1 << 20, std::fs::File::open(file).expect("raw file"));
    let mut head = [0u8; 20];
    r.read_exact(&mut head).unwrap();
    assert_eq!(&head[..8], b"SFDRUMS1");
    let n = u32::from_le_bytes(head[8..12].try_into().unwrap()) as usize;
    let len = u64::from_le_bytes(head[12..20].try_into().unwrap()) as usize;
    let mut names = Vec::new();
    for _ in 0..n {
        let mut k = [0u8; 4];
        r.read_exact(&mut k).unwrap();
        let mut b = vec![0u8; u32::from_le_bytes(k) as usize];
        r.read_exact(&mut b).unwrap();
        names.push(String::from_utf8(b).unwrap());
    }
    let mut bytes = vec![0u8; len * 4];
    let chans = (0..n)
        .map(|_| {
            r.read_exact(&mut bytes).unwrap();
            bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect()
        })
        .collect();
    (names, chans)
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (channels, mics) = raw(&a[1]);
    let song: aquafire_studio_model::Song = serde_json::from_str(&std::fs::read_to_string(&a[2]).unwrap()).unwrap();
    let tr = song.tracks.iter().find(|t| t.midi.is_some()).expect("a drum track");
    let m = tr.midi.as_ref().unwrap();
    let sr = song.sample_rate;
    let mut rd = hound::WavReader::open(&a[3]).unwrap();
    let ch = rd.spec().channels as usize;
    let all: Vec<f32> = match rd.spec().sample_format {
        hound::SampleFormat::Float => rd.samples::<f32>().map(|x| x.unwrap()).collect(),
        hound::SampleFormat::Int => {
            let k = 1.0 / (1i64 << (rd.spec().bits_per_sample - 1)) as f32;
            rd.samples::<i32>().map(|x| x.unwrap() as f32 * k).collect()
        }
    };
    let rl: Vec<f32> = all.iter().step_by(ch).copied().collect();
    let rr: Vec<f32> = all.iter().skip(ch - 1).step_by(ch).copied().collect();
    let notes = m.feel.place(&m.notes, song.bar1_offset_s, song.beat_s(), sr as f64);
    let times: Vec<(f64, u8)> = notes.iter().map(|(f, k, _)| (*f as f64 / sr as f64, *k)).collect();
    let env = |k: &str| std::env::var(k).ok().and_then(|s| s.parse::<f64>().ok());
    let first = times.iter().map(|x| x.0).fold(f64::INFINITY, f64::min);
    let last = times.iter().map(|x| x.0).fold(0.0, f64::max);
    let span = (env("FROM").map_or(first - 0.1, |b| song.bar_to_s(b)).max(0.0), env("TO").map_or(last + 2.0, |b| song.bar_to_s(b)).min(song.length_s));
    let sections: Vec<(String, f64, f64)> = song.sections.iter().map(|x| (x.name.clone(), song.bar_to_s(x.start_bar), song.bar_to_s(x.end_bar))).collect();
    let gain = 10f32.powf(env("GAIN").map_or(tr.gain_db, |g| g as f32) / 20.0);
    let mixes: Vec<(String, aquafire_studio_model::KitMix)> = if a.len() > 4 { a[4..].iter().map(|f| (f.clone(), serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap())).collect() } else { vec![("the song's mix".into(), m.mix.clone())] };
    let n = mics[0].len();
    for (name, mix) in mixes {
        let control = aquafire_studio_plugins::drummix::Control::new();
        control.set_all(aquafire_studio_engine::instrument::mix_of(&mix));
        let mut dm = aquafire_studio_plugins::drummix::DrumMix::new(&channels, sr as f32, control);
        let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
        let mut bufs: Vec<Vec<f32>> = vec![vec![0.0; 8192]; channels.len()];
        let mut i = 0;
        while i < n {
            let c = 8192.min(n - i);
            for (b, src) in bufs.iter_mut().zip(&mics) {
                b[..c].copy_from_slice(&src[i..i + c]);
            }
            dm.run(&mut bufs, &mut l[i..i + c], &mut r[i..i + c], aquafire_studio_plugins::drumgizmo::MIX_GAIN);
            i += c;
        }
        l.iter_mut().chain(r.iter_mut()).for_each(|x| *x *= gain);
        if let Ok(dir) = std::env::var("OUT") {
            let spec = hound::WavSpec { channels: 2, sample_rate: sr, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
            let stem = std::path::Path::new(&name).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "mix".into());
            let mut w = hound::WavWriter::create(std::path::Path::new(&dir).join(format!("{stem}.wav")), spec).unwrap();
            for j in 0..n {
                w.write_sample(l[j]).unwrap();
                w.write_sample(r[j]).unwrap();
            }
            w.finalize().unwrap();
        }
        let rep = compare(Stereo { l: &rl, r: &rr }, Stereo { l: &l, r: &r }, sr, &times, &sections, span);
        println!("=== {name}\n{}", rep.text());
    }
}
