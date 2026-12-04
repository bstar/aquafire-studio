//! MIDI files onto drum tracks.
//!
//! The song keeps its own tempo: a file's notes are placed by beat (ticks ÷ ticks per beat),
//! not by the file's tempo, so a groove written at any tempo lands on the song's grid.

use std::path::Path;

/// A note-on in a file: beats from the file's start, key, velocity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FileNote {
    pub beat: f64,
    pub key: u8,
    pub vel: u8,
    /// Beats until its note-off (0 when the file has none).
    pub len: f64,
}

/// Every note-on in a standard MIDI file, on any track or channel, in time order.
pub fn read_notes(path: &Path) -> Result<Vec<FileNote>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn parse(bytes: &[u8]) -> Result<Vec<FileNote>, String> {
    let smf = midly::Smf::parse(bytes).map_err(|e| format!("not a MIDI file ({e})"))?;
    let tpb = match smf.header.timing {
        midly::Timing::Metrical(t) => t.as_int() as f64,
        midly::Timing::Timecode(..) => return Err("timecode MIDI files are not supported (only bars and beats)".into()),
    };
    let mut notes = Vec::new();
    for track in &smf.tracks {
        let mut tick = 0u64;
        // The note still down on each (channel, key), by index.
        let mut down: std::collections::HashMap<(u8, u8), usize> = std::collections::HashMap::new();
        for ev in track {
            tick += ev.delta.as_int() as u64;
            let midly::TrackEventKind::Midi { channel, message } = ev.kind else { continue };
            let (key, vel) = match message {
                midly::MidiMessage::NoteOn { key, vel } => (key.as_int(), vel.as_int()),
                midly::MidiMessage::NoteOff { key, .. } => (key.as_int(), 0),
                _ => continue,
            };
            let beat = tick as f64 / tpb.max(1.0);
            if let Some(i) = down.remove(&(channel.as_int(), key)) {
                let n: &mut FileNote = &mut notes[i];
                n.len = beat - n.beat;
            }
            if vel > 0 {
                down.insert((channel.as_int(), key), notes.len());
                notes.push(FileNote { beat, key, vel, len: 0.0 });
            }
        }
    }
    notes.sort_by(|a, b| a.beat.total_cmp(&b.beat).then(a.key.cmp(&b.key)));
    Ok(notes)
}

/// A small standard MIDI file (format 0) from (beat, key, velocity) note-ons, for tests and
/// for saving a drum part.
pub fn write(notes: &[(f64, u8, u8)], tpb: u16) -> Vec<u8> {
    let mut evs: Vec<(u64, [u8; 3])> = Vec::new();
    for &(b, k, v) in notes {
        let t = (b * tpb as f64).round().max(0.0) as u64;
        evs.push((t, [0x99, k, v]));
        evs.push((t + (tpb as u64 / 8).max(1), [0x89, k, 0]));
    }
    evs.sort_by_key(|e| e.0);
    let mut trk = Vec::new();
    let mut last = 0;
    for (t, d) in evs {
        vlq(&mut trk, t - last);
        last = t;
        trk.extend_from_slice(&d);
    }
    trk.extend_from_slice(&[0, 0xff, 0x2f, 0]);
    let mut out = b"MThd\0\0\0\x06\0\0\0\x01".to_vec();
    out.extend_from_slice(&tpb.to_be_bytes());
    out.extend_from_slice(b"MTrk");
    out.extend_from_slice(&(trk.len() as u32).to_be_bytes());
    out.extend_from_slice(&trk);
    out
}

fn vlq(out: &mut Vec<u8>, mut v: u64) {
    let mut buf = vec![(v & 0x7f) as u8];
    v >>= 7;
    while v > 0 {
        buf.push((v & 0x7f) as u8 | 0x80);
        v >>= 7;
    }
    out.extend(buf.iter().rev());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_back_what_it_writes() {
        let f = write(&[(0.0, 36, 100), (1.0, 38, 90), (1.5, 42, 70), (300.25, 49, 127)], 480);
        let n = parse(&f).unwrap();
        assert_eq!(n.len(), 4);
        assert_eq!((n[1].beat, n[1].key, n[1].vel), (1.0, 38, 90));
        assert_eq!((n[3].beat, n[3].key), (300.25, 49));
    }
}
