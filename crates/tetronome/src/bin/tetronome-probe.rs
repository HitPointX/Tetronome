//! Phase 1 drift probe.
//!
//! Runs the headless clock, logs every strike's stream time against the
//! monotonic clock to CSV, and reports whether the offset between them stays
//! flat. A linear slope is crystal skew between the sound card and the system
//! clock and is expected; steps or curvature are the failure this exists to
//! catch.
//!
//! Overnight runs: wrap in `systemd-inhibit --what=idle:sleep` so the machine
//! does not suspend under it.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sdl3::event::Event;
use tetronome::audio::{Engine, EngineEvent};
use tetronome_core::Interval;

/// Mean residual may move this much between the first and last tenth of the
/// run before the run counts as drifting.
const FLAT_TOLERANCE_MS: f64 = 5.0;
/// A tick-to-tick residual jump this large means samples were lost (an xrun
/// or device reset), not ordinary callback jitter.
const STEP_THRESHOLD_MS: f64 = 50.0;
/// Beyond this the skew is implausible for a crystal and points at a bug.
const MAX_PLAUSIBLE_PPM: f64 = 200.0;

const USAGE: &str = "\
usage: tetronome-probe [options]
  --interval N    tick interval in whole seconds, 1-10 (default 1)
  --duration S    stop after S seconds (default: run until Ctrl+C)
  --csv PATH      CSV output path (default tetronome-probe-<unix time>.csv)
  --report S      print a status line every S seconds (default 60)
  --mute          render silence (the clock still runs at device pace)";

struct Args {
    interval: Interval,
    duration: Option<Duration>,
    csv: String,
    report: Duration,
    mute: bool,
}

fn parse_args() -> Result<Args, String> {
    let unix = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut args = Args {
        interval: Interval::default(),
        duration: None,
        csv: format!("tetronome-probe-{unix}.csv"),
        report: Duration::from_secs(60),
        mute: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--interval" => {
                let v = value()?;
                args.interval =
                    v.parse().ok().and_then(Interval::new).ok_or_else(|| format!("interval must be 1-10, got {v}"))?;
            }
            "--duration" => args.duration = Some(Duration::from_secs(parse_secs(&value()?)?)),
            "--report" => args.report = Duration::from_secs(parse_secs(&value()?)?.max(1)),
            "--csv" => args.csv = value()?,
            "--mute" => args.mute = true,
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok(args)
}

fn parse_secs(s: &str) -> Result<u64, String> {
    s.parse().map_err(|_| format!("expected whole seconds, got {s}"))
}

/// Offset between monotonic time and stream time for every strike.
#[derive(Default)]
struct Drift {
    base_ns: Option<i128>,
    /// (seconds since first strike, offset in ms relative to first strike)
    points: Vec<(f64, f64)>,
}

struct Summary {
    ticks: usize,
    span_s: f64,
    skew_ppm: f64,
    residual_rms_ms: f64,
    residual_max_ms: f64,
    max_jump_ms: f64,
    steps: usize,
    early_late_delta_ms: f64,
}

impl Drift {
    fn push(&mut self, wall_ns: u64, media_ns: u64) -> f64 {
        let offset = wall_ns as i128 - media_ns as i128;
        let base = *self.base_ns.get_or_insert(offset);
        let ms = (offset - base) as f64 / 1e6;
        let t = media_ns as f64 / 1e9;
        self.points.push((t, ms));
        ms
    }

    fn summary(&self) -> Option<Summary> {
        let n = self.points.len();
        if n < 3 {
            return None;
        }
        let t0 = self.points[0].0;
        let xs: Vec<f64> = self.points.iter().map(|p| p.0 - t0).collect();
        let ys: Vec<f64> = self.points.iter().map(|p| p.1).collect();
        let nf = n as f64;
        let mx = xs.iter().sum::<f64>() / nf;
        let my = ys.iter().sum::<f64>() / nf;
        let sxx: f64 = xs.iter().map(|x| (x - mx).powi(2)).sum();
        let sxy: f64 = xs.iter().zip(&ys).map(|(x, y)| (x - mx) * (y - my)).sum();
        let slope = if sxx > 0.0 { sxy / sxx } else { 0.0 }; // ms per s
        let residuals: Vec<f64> = xs.iter().zip(&ys).map(|(x, y)| y - (my + slope * (x - mx))).collect();

        let rms = (residuals.iter().map(|r| r * r).sum::<f64>() / nf).sqrt();
        let max = residuals.iter().fold(0.0f64, |m, r| m.max(r.abs()));
        let jumps: Vec<f64> = residuals.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
        let max_jump = jumps.iter().fold(0.0f64, |m, &j| m.max(j));
        let steps = jumps.iter().filter(|&&j| j > STEP_THRESHOLD_MS).count();
        let tenth = (n / 10).max(1);
        let mean = |r: &[f64]| r.iter().sum::<f64>() / r.len() as f64;
        let early_late = mean(&residuals[n - tenth..]) - mean(&residuals[..tenth]);

        Some(Summary {
            ticks: n,
            span_s: xs[n - 1],
            skew_ppm: slope * 1e3,
            residual_rms_ms: rms,
            residual_max_ms: max,
            max_jump_ms: max_jump,
            steps,
            early_late_delta_ms: early_late,
        })
    }
}

impl Summary {
    fn is_flat(&self) -> bool {
        self.early_late_delta_ms.abs() < FLAT_TOLERANCE_MS && self.steps == 0 && self.skew_ppm.abs() < MAX_PLAUSIBLE_PPM
    }

    fn print(&self) {
        println!("  ticks           {}", self.ticks);
        println!("  span            {}", fmt_duration(self.span_s));
        println!("  skew            {:+.2} ppm (sound card vs monotonic; crystal tolerance is normal)", self.skew_ppm);
        println!("  residual rms    {:.3} ms", self.residual_rms_ms);
        println!("  residual max    {:.3} ms", self.residual_max_ms);
        println!("  max tick jump   {:.3} ms ({} over {STEP_THRESHOLD_MS} ms)", self.max_jump_ms, self.steps);
        println!("  early->late     {:+.3} ms (tolerance ±{FLAT_TOLERANCE_MS} ms)", self.early_late_delta_ms);
        println!("  verdict         {}", if self.is_flat() { "FLAT" } else { "NOT FLAT" });
    }
}

fn fmt_duration(secs: f64) -> String {
    let s = secs as u64;
    format!("{}h{:02}m{:02}s", s / 3600, s / 60 % 60, s % 60)
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("error: {e}");
            }
            eprintln!("{USAGE}");
            return if e.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE };
        }
    };
    match run(args) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(2),
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Returns whether the run was flat.
fn run(args: Args) -> Result<bool, String> {
    let sdl = sdl3::init().map_err(|e| e.to_string())?;
    let audio = sdl.audio().map_err(|e| e.to_string())?;
    let mut pump = sdl.event_pump().map_err(|e| e.to_string())?;

    let (tx, rx) = mpsc::sync_channel(1024);
    let mut engine = Engine::open(&audio, args.interval, tx).map_err(|e| e.to_string())?;
    engine.set_muted(args.mute);

    let info = engine.info().clone();
    println!(
        "device: {} via {} at {} Hz, buffer {} frames",
        info.name.as_deref().unwrap_or("default"),
        info.driver,
        info.sample_rate,
        info.buffer_frames.map_or("unknown".to_string(), |f| f.to_string()),
    );
    println!("interval {} s, logging to {}. Ctrl+C to stop.", args.interval.seconds(), args.csv);

    let mut csv = BufWriter::new(File::create(&args.csv).map_err(|e| format!("{}: {e}", args.csv))?);
    writeln!(csv, "tick,run_index,position,sample_rate,media_ns,wall_ns,offset_ms").map_err(|e| e.to_string())?;

    let mut drift = Drift::default();
    let started = Instant::now();
    let mut next_report = args.report;
    engine.start();

    'run: loop {
        for event in pump.poll_iter() {
            match event {
                Event::Quit { .. } => break 'run,
                Event::AudioDeviceAdded { which, iscapture: false, .. } => {
                    println!("[device] playback device {which} added")
                }
                Event::AudioDeviceRemoved { which, iscapture: false, .. } => {
                    println!("[device] playback device {which} removed")
                }
                _ => {}
            }
        }

        let mut wrote = false;
        for event in rx.try_iter() {
            match event {
                EngineEvent::Tick { tick, sample_rate, media_ns, wall_ns } => {
                    // The start strike is rendered while SDL prefills the empty
                    // device buffer back to back, so its wall time reads early.
                    // Log it, but keep it out of the fit.
                    let offset = if tick.run_index == 0 { f64::NAN } else { drift.push(wall_ns, media_ns) };
                    writeln!(
                        csv,
                        "{},{},{},{sample_rate},{media_ns},{wall_ns},{offset:.4}",
                        tick.index, tick.run_index, tick.position
                    )
                    .map_err(|e| e.to_string())?;
                    wrote = true;
                }
                EngineEvent::RateChanged { from, to, position } => {
                    let clock = engine.clock();
                    println!(
                        "[device] rate {from} -> {to} Hz at frame {position}; ticks fired {}, phase {:.3}",
                        clock.ticks_fired(),
                        clock.phase()
                    );
                }
            }
        }
        if wrote {
            csv.flush().map_err(|e| e.to_string())?;
        }

        let elapsed = started.elapsed();
        if elapsed >= next_report {
            next_report += args.report;
            if let Some(s) = drift.summary() {
                println!(
                    "{}  ticks {}  skew {:+.2} ppm  residual rms {:.3} ms max {:.3} ms  steps {}",
                    fmt_duration(elapsed.as_secs_f64()),
                    s.ticks,
                    s.skew_ppm,
                    s.residual_rms_ms,
                    s.residual_max_ms,
                    s.steps
                );
            }
        }
        if args.duration.is_some_and(|d| elapsed >= d) {
            break;
        }
        // Paces this logging loop only; all timing comes from the audio callback.
        std::thread::sleep(Duration::from_millis(50));
    }

    engine.stop();
    let dropped = engine.dropped_events();
    println!("\nsummary ({})", args.csv);
    if dropped > 0 {
        println!("  WARNING: {dropped} tick events dropped by the logger (clock unaffected)");
    }
    match drift.summary() {
        Some(s) => {
            s.print();
            Ok(s.is_flat())
        }
        None => {
            println!("  not enough ticks to analyse");
            Ok(false)
        }
    }
}
