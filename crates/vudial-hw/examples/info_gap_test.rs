//! Request-gap test for info requests. Reads UID, BUILD, FW, HW, PROTO and
//! the easing config of every online dial with the default gap as a
//! baseline, then repeats the same sequence for each test gap and compares
//! every reply with the baseline. Counts per gap: ok, lost (no reply in
//! 1.5 s), mismatch (reply differs from baseline: desync or late reply),
//! error (non-OK status, malformed frame). Read-only: no value, backlight
//! or e-ink commands.
//!
//! Usage: cargo run -p vudial-hw --example info_gap_test -- [ROUNDS [GAP_MS...]]
//!
//! ROUNDS defaults to 10, gaps to 0 10 20 30 40 50.

use std::collections::BTreeMap;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use vudial_hw::{Error, Hub, SerialTransport, Transport};

const TIMEOUT: Duration = Duration::from_millis(1500);
const SEGMENT_PAUSE: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Req {
    Uid,
    Build,
    Fw,
    Hw,
    Proto,
    Easing,
}

const SEQUENCE: [Req; 6] = [Req::Uid, Req::Build, Req::Fw, Req::Hw, Req::Proto, Req::Easing];

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn read<T: Transport>(hub: &mut Hub<T>, req: Req, i: u8) -> vudial_hw::Result<String> {
    match req {
        Req::Uid => hub.device_uid(i),
        Req::Build => hub.build_info(i),
        Req::Fw => hub.fw_info(i),
        Req::Hw => hub.hw_info(i),
        Req::Proto => hub.protocol_info(i),
        Req::Easing => hub.easing_config(i).map(|e| format!("{e:?}")),
    }
}

#[derive(Default)]
struct DialStats {
    ok: usize,
    lost: usize,
    mismatch: usize,
    error: usize,
    t_min: Option<Duration>,
    t_max: Duration,
    t_total: Duration,
    replies: usize,
}

#[derive(Default)]
struct GapStats {
    dials: BTreeMap<u8, DialStats>,
    lost_by_req: BTreeMap<Req, usize>,
    mismatch_by_req: BTreeMap<Req, usize>,
    notes: Vec<String>,
}

impl GapStats {
    fn record(&mut self, i: u8, req: Req, r: vudial_hw::Result<String>, expected: &str, took: Duration) {
        let d = self.dials.entry(i).or_default();
        match r {
            Ok(v) => {
                d.replies += 1;
                d.t_total += took;
                d.t_max = d.t_max.max(took);
                d.t_min = Some(d.t_min.map_or(took, |m| m.min(took)));
                if v == expected {
                    d.ok += 1;
                } else {
                    d.mismatch += 1;
                    *self.mismatch_by_req.entry(req).or_default() += 1;
                    self.notes.push(format!("d{i} {req:?}: got {v:?}"));
                }
            }
            Err(Error::Timeout) => {
                d.lost += 1;
                *self.lost_by_req.entry(req).or_default() += 1;
            }
            Err(e) => {
                d.error += 1;
                self.notes.push(format!("d{i} {req:?}: {e}"));
            }
        }
    }

    fn report(&self, gap: Duration) {
        let sum = |f: fn(&DialStats) -> usize| self.dials.values().map(f).sum::<usize>();
        println!(
            "gap {:>3} ms: ok {}, lost {}, mismatch {}, error {}",
            gap.as_millis(),
            sum(|d| d.ok),
            sum(|d| d.lost),
            sum(|d| d.mismatch),
            sum(|d| d.error),
        );
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        for (i, d) in &self.dials {
            println!(
                "  d{i}: ok {:>3} lost {:>3} mismatch {:>3} error {:>3}  reply min/avg/max {:.0}/{:.0}/{:.0} ms",
                d.ok,
                d.lost,
                d.mismatch,
                d.error,
                ms(d.t_min.unwrap_or_default()),
                ms(d.t_total) / d.replies.max(1) as f64,
                ms(d.t_max),
            );
        }
        if !self.lost_by_req.is_empty() {
            println!("  lost by request: {:?}", self.lost_by_req);
        }
        if !self.mismatch_by_req.is_empty() {
            println!("  mismatch by request: {:?}", self.mismatch_by_req);
        }
        for n in self.notes.iter().take(10) {
            println!("  note: {n}");
        }
        if self.notes.len() > 10 {
            println!("  ... {} more notes", self.notes.len() - 10);
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let rounds: usize = args.next().map(|s| s.parse()).transpose()?.unwrap_or(10);
    let mut gaps: Vec<Duration> =
        args.map(|s| s.parse().map(Duration::from_millis)).collect::<Result<_, _>>()?;
    if gaps.is_empty() {
        gaps = [0, 10, 20, 30, 40, 50].map(Duration::from_millis).to_vec();
    }

    let Some(path) = SerialTransport::find()?.into_iter().next() else {
        return Err("no hub with VID 0403 / PID 6015 attached".into());
    };
    println!("opening {path}");
    let mut hub = Hub::new(SerialTransport::open(&path)?).with_timeout(TIMEOUT);
    hub.rescan_bus()?;
    let dials = hub.online_dials()?;
    if dials.is_empty() {
        return Err("no dial online".into());
    }
    println!("online: {dials:?}; rounds {rounds}");

    // Baseline with the default gap.
    let mut baseline: BTreeMap<(u8, Req), String> = BTreeMap::new();
    for &i in &dials {
        for req in SEQUENCE {
            let v = read(&mut hub, req, i).map_err(|e| format!("baseline d{i} {req:?}: {e}"))?;
            baseline.insert((i, req), v);
        }
        println!("baseline d{i}: uid {}", baseline[&(i, Req::Uid)]);
    }

    for &gap in &gaps {
        std::thread::sleep(SEGMENT_PAUSE);
        let mut hub_gap = Hub::new(hub.into_inner()).with_timeout(TIMEOUT).with_request_gap(gap);
        let mut st = GapStats::default();
        let start = Instant::now();
        for _ in 0..rounds {
            for &i in &dials {
                for req in SEQUENCE {
                    let t0 = Instant::now();
                    let r = read(&mut hub_gap, req, i);
                    st.record(i, req, r, &baseline[&(i, req)], t0.elapsed());
                }
            }
        }
        st.report(gap);
        println!("  segment {:.1} s", start.elapsed().as_secs_f64());
        hub = Hub::new(hub_gap.into_inner()).with_timeout(TIMEOUT);
    }
    Ok(())
}
