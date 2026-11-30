//! Measures what the Kit view's controls do to a song's drums, over the focus phrases: each
//! mic's share of its drum, then every mic model, distance and aim, the room and each part's
//! EQ against the song's own mix, as Focus reports them.
//! `cargo run --release -p aquafire-studio-engine --example kit_focus -- SONG_DIR [RAW_DIR]`
//! (`RAW_DIR` keeps the kit's raw render between runs.)
use aquafire_studio_engine::focus::{self, Clip};
use aquafire_studio_engine::instrument::mix_of;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let song = aquafire_studio_model::Song::load(std::path::Path::new(&a[1])).expect("song");
    let t = song.tracks.iter().find(|t| t.is_midi()).expect("a drum track");
    let midi = t.midi.as_ref().unwrap();
    let aquafire_studio_model::Instrument::DrumGizmo { kit: file } = &midi.instrument;
    let kit = aquafire_studio_plugins::kit::kits_in(file.parent().unwrap()).into_iter().find(|k| k.file == *file).expect("kit");
    let sr = song.sample_rate;
    let ph = focus::phrases(&kit, &|n| midi.notes.iter().filter(|x| x.key == n).count(), sr);
    let t0 = std::time::Instant::now();
    let cache = a.get(2).map(|d| std::path::Path::new(d).join(format!("focus_{:x}.wav", ph.key(file, sr))));
    let channels: Vec<String> = kit.channels.iter().take(16).cloned().collect();
    let raw = match cache.as_ref().filter(|c| c.exists()) {
        Some(c) => {
            let mut r = hound::WavReader::open(c).unwrap();
            let n = r.spec().channels as usize;
            let mut raw = vec![Vec::new(); n];
            for (i, s) in r.samples::<f32>().enumerate() {
                raw[i % n].push(s.unwrap());
            }
            raw
        }
        None => {
            let (_, raw) = Clip::render_raw(&kit, sr, &ph).expect("render");
            if let Some(c) = &cache {
                let spec = hound::WavSpec { channels: raw.len() as u16, sample_rate: sr, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
                let mut w = hound::WavWriter::create(c, spec).unwrap();
                for j in 0..raw[0].len() {
                    for m in &raw {
                        w.write_sample(m[j]).unwrap();
                    }
                }
                w.finalize().unwrap();
            }
            raw
        }
    };
    let clip = Clip::from_raw(sr, channels.clone(), &raw, &ph);
    println!("clip: {:.1} s of {} mics in {:.1} s", clip.raw[0].len() as f64 / sr as f64, clip.raw.len(), t0.elapsed().as_secs_f64());
    let own = midi.mix;
    let base = mix_of(&own);
    let t1 = std::time::Instant::now();
    let shares = focus::shares(&clip, &base);
    println!("shares measured in {:.2} s", t1.elapsed().as_secs_f64());
    for (i, c) in channels.iter().enumerate() {
        println!("  {c:<14} {:<10} {:>7.1} dB{}", aquafire_studio_model::KIT_PARTS[clip.part_of(i)], shares[i], if shares[i] < focus::FAINT_DB { "  barely heard" } else { "" });
    }
    let solo = std::env::var("SOLO").is_ok();
    let only = |mut m: aquafire_studio_engine::instrument::Mix, part: usize| {
        if solo {
            for (i, mic) in m.mics.iter_mut().enumerate() {
                if clip.part_of(i) != part {
                    mic[1] = 0.0;
                }
            }
        }
        m
    };
    // `MIC=1`: each mic by itself, as Focus plays it with Only this mic on.
    let alone = std::env::var("MIC").is_ok();
    let show = |what: &str, part: usize, mic: Option<usize>, k: &aquafire_studio_model::KitMix| {
        let pick = |m: aquafire_studio_engine::instrument::Mix| match mic.filter(|_| alone) {
            Some(i) => focus::only_mic(i, &m),
            None => only(m, part),
        };
        let (r, _) = focus::report(&clip, part, mic, &pick(base), &pick(mix_of(k)), mic.filter(|_| !alone).map(|i| shares[i]));
        println!("  {what:<34} {}", r.line);
    };
    println!("\nmics{}:", if solo { " (only the part's own mics)" } else { "" });
    for (i, c) in channels.iter().enumerate() {
        let part = clip.part_of(i);
        for (n, model) in aquafire_studio_model::MicModel::ALL.iter().enumerate() {
            let mut k = own;
            k.mics[i].model = Some(*model);
            show(&format!("{c} model {n}"), part, Some(i), &k);
        }
        for d in [-1.0, 1.0] {
            let mut k = own;
            k.mics[i].distance = d;
            show(&format!("{c} distance {d:+}"), part, Some(i), &k);
            let mut k = own;
            k.mics[i].position = d;
            show(&format!("{c} aim {d:+}"), part, Some(i), &k);
        }
    }
    println!("\nparts:");
    for (p, name) in aquafire_studio_model::KIT_PARTS.iter().enumerate() {
        for (what, f) in [("level +6", 0usize), ("low +9", 1), ("mid +9", 2), ("high +9", 3)] {
            let k = own;
            let mut v = k.parts[p].values();
            v[f] += if f == 0 { 6.0 } else { 9.0 };
            let mut m = mix_of(&k);
            m.parts[p] = v;
            let (r, _) = focus::report(&clip, p, None, &only(base, p), &only(m, p), None);
            println!("  {:<34} {}", format!("{name} {what}"), r.line);
        }
    }
    println!("\nwhole kit (on the groove):");
    for (what, at, v) in [("room small", 4usize, 1.0f32), ("room medium", 4, 2.0), ("room large", 4, 3.0), ("room mics 8 m back", 2, 8.0), ("overheads narrow", 3, 0.0), ("drive +6", 0, 6.0), ("smash +6", 1, 6.0)] {
        let mut m = base;
        m.bus[at] = v;
        let part = if at == 3 { 4 } else { 5 };
        let (r, _) = focus::report(&clip, part, None, &only(base, part), &only(m, part), None);
        println!("  {what:<34} {}", r.line);
    }
}
