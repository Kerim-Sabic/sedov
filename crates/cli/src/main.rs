//! Sedov on the command line: files into sounds, sounds into files, and a
//! simulated room to try them in.

mod wav;

use sedov_core::dsp::Resampler;
use sedov_core::parcel::{Kind, Parcel};
use sedov_core::phy::{Channel, SAMPLE_RATE};
use sedov_core::rng::Rng;
use sedov_core::sim::{Conversation, Scene};
use sedov_core::station::{Event, Setup, Station, MAX_CONTENT};
use sedov_core::{picture, station};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const HELP: &str = "\
Sedov sends files by sound.

  sedov send FILE [-o OUT.wav] [--silent]
  sedov send -m MESSAGE [-o OUT.wav] [--silent]
      Turn a file or a message into a sound that every Sedov near can read.

  sedov hear IN.wav [-d FOLDER]
      Read what a recording contains, and save the files in it.

  sedov room IN.wav OUT.wav [--distance METRES] [--noise DB] [--seed N]
      What one phone's microphone would record if another phone played IN.wav:
      small loudspeakers, echoes, background noise, unsteady hands.

  sedov bench [--bytes N] [--rooms N] [--noise DB] [--table]
      Send files between two phones in simulated rooms, and time them.
      With --table, the phones lie still instead of being held.
";

type Outcome = Result<(), Box<dyn Error>>;

/// Command line arguments: `--name value` pairs, flags, and the rest.
struct Args(Vec<String>);

impl Args {
    fn flag(&mut self, name: &str) -> bool {
        let at = self.0.iter().position(|a| a == name);
        at.map(|i| self.0.remove(i)).is_some()
    }

    fn value(&mut self, name: &str) -> Result<Option<String>, String> {
        let Some(at) = self.0.iter().position(|a| a == name) else { return Ok(None) };
        self.0.remove(at);
        if at == self.0.len() {
            return Err(format!("{name} needs a value"));
        }
        Ok(Some(self.0.remove(at)))
    }

    fn number(&mut self, name: &str, usual: f64) -> Result<f64, String> {
        match self.value(name)? {
            Some(v) => v.parse().map_err(|_| format!("{name} needs a number, not {v}")),
            None => Ok(usual),
        }
    }

    fn next(&mut self, what: &str) -> Result<String, String> {
        if self.0.is_empty() || self.0[0].starts_with("--") {
            return Err(format!("{what} is missing"));
        }
        Ok(self.0.remove(0))
    }

    fn done(self) -> Result<(), String> {
        self.0.first().map_or(Ok(()), |a| Err(format!("what does {a} mean here?")))
    }
}

fn main() -> ExitCode {
    let mut args = Args(std::env::args().skip(1).collect());
    let outcome = match args.next("a command").as_deref() {
        Ok("send") => send(args),
        Ok("hear") => hear(args),
        Ok("room") => room(args),
        Ok("bench") => bench(args),
        _ => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
    };
    if let Err(e) = outcome {
        eprintln!("sedov: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn send(mut args: Args) -> Outcome {
    let channel = if args.flag("--silent") { Channel::Silent } else { Channel::Audible };
    let out = args.value("-o")?.map(PathBuf::from);
    let (parcel, usual) = match args.value("-m")? {
        Some(message) => (Parcel::text(&message), PathBuf::from("message.wav")),
        None => {
            let file = args.next("a file, or -m and a message,")?;
            let path = Path::new(&file);
            let body = std::fs::read(path).map_err(|e| format!("{file}: {e}"))?;
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let usual = PathBuf::from(format!("{name}.wav"));
            (Parcel { kind: Kind::File, name, mime: String::new(), preview: Vec::new(), body }, usual)
        }
    };
    args.done()?;
    let content = parcel.seal();
    if content.len() > MAX_CONTENT {
        return Err(format!("{} bytes are too many for sound; {MAX_CONTENT} would fit", content.len()).into());
    }
    let mut phone = Station::new(1);
    phone.configure(Setup { channel, broadcast: true, ..Setup::default() });
    phone.send(&content, 0.0);
    let (mut now, mut sound) = (0.0, vec![0.0; 4800]);
    loop {
        let Some(frame) = phone.tick(now) else {
            now += 0.02;
            continue;
        };
        sound.extend(&frame);
        sound.extend([0.0; 4800]);
        now = sound.len() as f64 / SAMPLE_RATE;
        phone.played(now);
        // Some more than needed, in case a part gets lost.
        let enough = |e: Event| matches!(e, Event::Sending(p) if p.have as f64 >= p.blocks as f64 * 1.35 + 2.0);
        if std::iter::from_fn(|| phone.poll()).any(enough) {
            break;
        }
    }
    let out = out.unwrap_or(usual);
    wav::write(&out, &sound, SAMPLE_RATE as u32)?;
    println!("{}: {:.1} s of sound for {} bytes", out.display(), sound.len() as f64 / SAMPLE_RATE, content.len());
    Ok(())
}

fn hear(mut args: Args) -> Outcome {
    let folder = PathBuf::from(args.value("-d")?.unwrap_or_else(|| ".".into()));
    let input = args.next("a recording")?;
    args.done()?;
    let (sound, rate) = wav::read(Path::new(&input))?;
    let sound = Resampler::convert(&sound, rate as f64, SAMPLE_RATE);
    let mut phone = Station::new(1);
    let mut found = 0;
    let silence = vec![0.0; 24_000];
    for (i, chunk) in sound.chunks(960).chain(silence.chunks(960)).enumerate() {
        phone.hear(chunk, i as f64 * 0.02);
        while let Some(e) = phone.poll() {
            let Event::Received { content, .. } = e else { continue };
            let Some(opened) = Parcel::open(&content, content.len()) else {
                eprintln!("sedov: something arrived that this version cannot open");
                continue;
            };
            found += 1;
            keep(&folder, opened.parcel)?;
        }
    }
    if found == 0 {
        return Err(format!("nothing could be read from {input}").into());
    }
    Ok(())
}

/// Print a message, or save a file without ever replacing another.
fn keep(folder: &Path, p: Parcel) -> Outcome {
    if p.kind == Kind::Text {
        println!("{}", String::from_utf8_lossy(&p.body));
        return Ok(());
    }
    let (mut name, mut body) = (p.name, p.body);
    if p.kind == Kind::Picture {
        let picture = picture::decode(&body).ok_or("a picture arrived damaged")?;
        body = format!("P6\n{} {}\n255\n", picture.width, picture.height).into_bytes();
        body.extend(picture.rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]));
        name = format!("{}.ppm", if name.is_empty() { "photo" } else { &name });
    }
    // The name comes from someone else: no folders, nothing hidden.
    let safe: String =
        name.chars().map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c }).collect();
    let safe = match safe.trim_matches(['.', ' ']) {
        "" => "file",
        s => s,
    };
    let (stem, ending) = safe.rsplit_once('.').map_or((safe, String::new()), |(s, e)| (s, format!(".{e}")));
    let path = (0..)
        .map(|i| folder.join(if i == 0 { safe.to_string() } else { format!("{stem} ({i}){ending}") }))
        .find(|p| !p.exists())
        .unwrap_or_else(|| folder.join(safe));
    std::fs::write(&path, &body).map_err(|e| format!("{}: {e}", path.display()))?;
    println!("{}: {} bytes", path.display(), body.len());
    Ok(())
}

fn room(mut args: Args) -> Outcome {
    let distance = args.number("--distance", 0.3)?;
    let noise_db = args.number("--noise", 40.0)?;
    let seed = args.number("--seed", 1.0)? as u64;
    let (input, output) = (args.next("the sound to play")?, args.next("a name for the recording")?);
    args.done()?;
    let (sound, rate) = wav::read(Path::new(&input))?;
    let scene = Scene { noise_db, ..Scene::home(distance.max(0.02), seed) };
    let heard = scene.transmit(&Resampler::convert(&sound, rate as f64, SAMPLE_RATE));
    wav::write(Path::new(&output), &heard, SAMPLE_RATE as u32)?;
    Ok(())
}

fn bench(mut args: Args) -> Outcome {
    let bytes = (args.number("--bytes", 20_000.0)? as usize).clamp(1, MAX_CONTENT);
    let rooms = (args.number("--rooms", 16.0)? as u64).max(1);
    let noise_db = args.number("--noise", 40.0)?;
    let still = args.flag("--table");
    args.done()?;
    println!(
        "{bytes} random bytes, {rooms} simulated rooms, {noise_db} dB of noise, phones {}\n",
        if still { "lying still" } else { "in hand" }
    );
    println!("distance   arrived   time (middle)   slowest   bytes per second");
    for distance in [0.05, 0.15, 0.4, 1.0, 2.5] {
        let run = |seed: u64| {
            let mut rng = Rng::new(seed);
            let content: Vec<u8> = (0..bytes).map(|_| rng.next_u32() as u8).collect();
            let shake = if still { 0.0 } else { 1.0 };
            let mut talk = Conversation::new(Scene { noise_db, shake, ..Scene::home(distance, seed) });
            (0..20).for_each(|_| drop(talk.step()));
            let start = talk.now;
            talk.phones[0].send(&content, start);
            let limit = 30.0 + station::estimate(bytes, 300.0, &Setup::default());
            while talk.now - start < limit {
                let events = talk.step();
                if events[0].iter().any(|e| matches!(e, Event::Unanswered { .. })) {
                    return None;
                }
                if events[1].iter().any(|e| matches!(e, Event::Received { content: c, .. } if *c == content)) {
                    return Some(talk.now - start);
                }
            }
            None
        };
        let mut times: Vec<f64> = std::thread::scope(|s| {
            let all: Vec<_> = (0..rooms).map(|seed| s.spawn(move || run(seed))).collect();
            all.into_iter().filter_map(|t| t.join().ok().flatten()).collect()
        });
        times.sort_by(f64::total_cmp);
        match (times.get(times.len() / 2), times.last()) {
            (Some(middle), Some(slowest)) => println!(
                "{:>6.2} m   {:>3}/{rooms:<3}   {middle:>11.2} s   {slowest:>5.1} s   {:>16.0}",
                distance,
                times.len(),
                bytes as f64 / middle
            ),
            _ => println!("{distance:>6.2} m     0/{rooms:<3}"),
        }
    }
    Ok(())
}
