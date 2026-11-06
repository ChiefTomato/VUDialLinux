//! Sustained update-interval test. For each interval, sends 0x03 (needle,
//! triangle wave 10–90 %, 4 s period) then 0x13 (dim R/G/B, 1 s steps) to
//! every online dial once per interval for a fixed segment, with a device
//! map read every 5 s (as the vudiald bus probe). Reports per-pass time,
//! overruns (pass longer than the interval) and lost replies. Each segment
//! ends with all needles at 50 % and backlights white for a visual check.
//! Then one SET_DIAL_PERC_MULTIPLE (0x04) segment: 25 %, 75 %, 0 %.
//! Ends with all needles at 0 % and backlights off. No e-ink commands.
//!
//! Usage: cargo run -p vudial-hw --example interval_test -- [SEGMENT_S [INTERVAL_MS...]]
//!
//! SEGMENT_S defaults to 10, intervals to 1000 500 250 100 50.

use std::process::ExitCode;
use std::time::{Duration, Instant};

use vudial_hw::{Error, Hub, Rgbw, SerialTransport};

const PROBE_EVERY: Duration = Duration::from_secs(5);
const HOLD: Duration = Duration::from_secs(3);
const WAVE_PERIOD: f64 = 4.0;
const CHECK_COLOR: Rgbw = Rgbw::new(20, 20, 20, 0);

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Default)]
struct Stats {
    passes: usize,
    overruns: usize,
    sent: usize,
    lost: usize,
    errors: Vec<String>,
    probes: usize,
    probe_time: Duration,
    pass_min: Option<Duration>,
    pass_max: Duration,
    pass_total: Duration,
}

impl Stats {
    fn record(&mut self, r: vudial_hw::Result<()>, label: impl FnOnce() -> String) {
        self.sent += 1;
        match r {
            Ok(()) => {}
            Err(Error::Timeout) => self.lost += 1,
            Err(e) => self.errors.push(format!("{}: {e}", label())),
        }
    }

    fn pass(&mut self, took: Duration, interval: Duration) {
        self.passes += 1;
        self.pass_total += took;
        self.pass_max = self.pass_max.max(took);
        self.pass_min = Some(self.pass_min.map_or(took, |m| m.min(took)));
        if took > interval {
            self.overruns += 1;
        }
    }

    fn report(&self, interval: Duration) {
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let avg = ms(self.pass_total) / self.passes.max(1) as f64;
        println!(
            "interval {:>4} ms: {} passes, pass min/avg/max {:.0}/{avg:.0}/{:.0} ms, \
             {} overruns, {}/{} lost, {} other errors, {} probes avg {:.0} ms",
            interval.as_millis(),
            self.passes,
            ms(self.pass_min.unwrap_or_default()),
            ms(self.pass_max),
            self.overruns,
            self.lost,
            self.sent,
            self.errors.len(),
            self.probes,
            ms(self.probe_time) / self.probes.max(1) as f64,
        );
        for e in self.errors.iter().take(10) {
            println!("  error: {e}");
        }
    }
}

/// Triangle wave 10–90 % with period `WAVE_PERIOD` seconds.
fn wave(t: f64) -> u8 {
    let phase = (t / WAVE_PERIOD).fract();
    let tri = if phase < 0.5 { phase * 2.0 } else { 2.0 - phase * 2.0 };
    (10.0 + tri * 80.0).round() as u8
}

fn color(t: f64) -> Rgbw {
    match (t as u64) % 3 {
        0 => Rgbw::new(40, 0, 0, 0),
        1 => Rgbw::new(0, 40, 0, 0),
        _ => Rgbw::new(0, 0, 40, 0),
    }
}

fn hold_all<T: vudial_hw::Transport>(
    hub: &mut Hub<T>,
    dials: &[u8],
    percent: u8,
    c: Rgbw,
) -> vudial_hw::Result<()> {
    for &i in dials {
        hub.set_percent(i, percent)?;
        hub.set_backlight(i, c)?;
    }
    Ok(())
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let segment = Duration::from_secs(args.next().map(|s| s.parse()).transpose()?.unwrap_or(10));
    let mut intervals: Vec<Duration> =
        args.map(|s| s.parse().map(Duration::from_millis)).collect::<Result<_, _>>()?;
    if intervals.is_empty() {
        intervals = [1000, 500, 250, 100, 50].map(Duration::from_millis).to_vec();
    }

    let Some(path) = SerialTransport::find()?.into_iter().next() else {
        return Err("no hub with VID 0403 / PID 6015 attached".into());
    };
    println!("opening {path}");
    let mut hub = Hub::new(SerialTransport::open(&path)?);
    hub.rescan_bus()?;
    let dials = hub.online_dials()?;
    if dials.is_empty() {
        return Err("no dial online".into());
    }
    println!("online: {dials:?}; segment {} s", segment.as_secs());

    for &interval in &intervals {
        println!("{} segment {} ms", now(), interval.as_millis());
        let mut st = Stats::default();
        let start = Instant::now();
        let mut next_probe = start + PROBE_EVERY;
        let mut next = start;
        while start.elapsed() < segment {
            let pass_start = Instant::now();
            let t = start.elapsed().as_secs_f64();
            let (p, c) = (wave(t), color(t));
            for &i in &dials {
                st.record(hub.set_percent(i, p), || format!("0x03 d{i}"));
                st.record(hub.set_backlight(i, c), || format!("0x13 d{i}"));
            }
            st.pass(pass_start.elapsed(), interval);
            if Instant::now() >= next_probe {
                let t0 = Instant::now();
                let r = hub.devices_map().map(|m| {
                    let online = m.iter().filter(|&&b| b).count();
                    if online != dials.len() {
                        println!("  probe: {online} online, expected {}", dials.len());
                    }
                });
                st.record(r, || "0x07".into());
                st.probes += 1;
                st.probe_time += t0.elapsed();
                next_probe += PROBE_EVERY;
            }
            next += interval;
            let now = Instant::now();
            if next > now {
                std::thread::sleep(next - now);
            } else {
                next = now;
            }
        }
        st.report(interval);
        println!("{} hold: needles 50 %, backlights white", now());
        hold_all(&mut hub, &dials, 50, CHECK_COLOR)?;
        std::thread::sleep(HOLD);
    }

    for p in [25, 75, 0] {
        println!("{} 0x04: all dials {p} %", now());
        let values: Vec<(u8, u8)> = dials.iter().map(|&i| (i, p)).collect();
        hub.set_percent_multiple(&values)?;
        std::thread::sleep(HOLD);
    }

    hold_all(&mut hub, &dials, 0, Rgbw::OFF)?;
    println!("{} reset: needles 0 %, backlights off", now());
    Ok(())
}

/// Wall-clock time of day (UTC) as HH:MM:SS, for matching with observations.
fn now() -> String {
    let s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{:02}:{:02}:{:02}Z", s / 3600 % 24, s / 60 % 60, s % 60)
}
