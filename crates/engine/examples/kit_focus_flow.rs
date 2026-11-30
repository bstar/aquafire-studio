//! Drives Focus the way the app and the CLI do, on a song folder (use a scratch copy: it
//! edits the kit mix): waits for the kit's focus loop, focuses the snare, swaps its mic and
//! prints the report; then does the same to a mic that carries nothing.
//! `cargo run --release -p aquafire-studio-engine --example kit_focus_flow -- ALBUM_DIR SONG_DIR`
use aquafire_studio_engine::{Command, Engine, Who};
use std::time::{Duration, Instant};

fn run(e: &mut Engine, json: &str) {
    let cmd: Command = serde_json::from_str(json).expect("a command");
    match e.execute(cmd, Who::You) {
        Ok(l) => println!("> {json}\n  {l}"),
        Err(err) => println!("> {json}\n  ERROR {err}"),
    }
}

/// Polls until `done` (or two minutes pass).
fn wait(e: &mut Engine, what: &str, done: impl Fn(&Engine) -> bool) {
    let t = Instant::now();
    while !done(e) && t.elapsed() < Duration::from_secs(120) {
        e.poll();
        std::thread::sleep(Duration::from_millis(30));
    }
    println!("  ({what}: {:.1?}{})", t.elapsed(), if done(e) { "" } else { ", GAVE UP" });
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mut e = Engine::new(a[1].clone().into());
    e.execute(Command::OpenSong { path: a[2].clone().into() }, Who::You).expect("song");
    let id = e.song().and_then(|s| s.tracks.iter().find(|t| t.is_midi()).map(|t| t.id)).expect("a drum track");
    wait(&mut e, "focus loop made", |e| e.kit_focus_status(id) != "making");
    println!("status: {}", e.kit_focus_status(id));
    wait(&mut e, "shares measured", |e| e.kit_shares(id).is_some());
    println!("shares: {:?}", e.kit_shares(id).map(|s| s.map(|x| x.round())));
    for (focus, change) in [
        (r#"{"cmd":"kit_focus","mic":"SnareTop"}"#, r#"{"cmd":"set_kit_mic","track":"Kit","mic":"SnareTop","model":"md421","distance":1}"#),
        (r#"{"cmd":"kit_focus","mic":"KDrumInside"}"#, r#"{"cmd":"set_kit_mic","track":"Kit","mic":"KDrumInside","model":"d112","distance":1}"#),
        (r#"{"cmd":"kit_focus","part":"room","solo":true}"#, r#"{"cmd":"set_kit_bus","track":"Kit","room_size":"large"}"#),
        (r#"{"cmd":"kit_focus","part":"room","solo":false}"#, r#"{"cmd":"kit_listen","to":"difference"}"#),
    ] {
        run(&mut e, focus);
        run(&mut e, change);
        wait(&mut e, "measured", |e| !e.kit_busy() && e.kit_report().is_some());
        println!("  focus:  {}", serde_json::to_string(&e.kit_focus()).unwrap());
        println!("  report: {}", e.kit_report().map_or("none".into(), |r| r.line.clone()));
    }
    run(&mut e, r#"{"cmd":"kit_mark"}"#);
    wait(&mut e, "measured", |e| !e.kit_busy() && e.kit_report().is_some_and(|r| r.same));
    println!("  report: {}", e.kit_report().map_or("none".into(), |r| r.line.clone()));
    run(&mut e, r#"{"cmd":"compare_kit","on":true,"before":true}"#);
    run(&mut e, r#"{"cmd":"kit_focus","on":false}"#);
    println!("  focus:  {:?}", e.kit_focus());
}
