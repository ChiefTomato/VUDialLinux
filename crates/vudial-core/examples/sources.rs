//! Read every data source available on this machine 5 times, 1 s apart, and
//! print the raw value and the needle percentage for the default range.
//! Read-only; drives no dial.
//!
//! Usage: cargo run -p vudial-core --example sources

use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::Duration;

use vudial_core::config::{GpuMetric, GpuVendor, NetDirection, Range, Source};
use vudial_core::source::{self, Sampler, hwmon};

fn main() {
    let value_file = std::env::temp_dir().join(format!("vudial-sources-{}", std::process::id()));
    std::fs::write(&value_file, "37.5\n").unwrap();

    let mut sources: Vec<(String, Source, Range)> = vec![
        ("cpu".into(), Source::Cpu {}, Range::default()),
        ("ram".into(), Source::Ram {}, Range::default()),
        ("disk /".into(), Source::Disk { mount: PathBuf::from("/") }, Range::default()),
        ("file".into(), Source::File { path: value_file.clone() }, Range::default()),
    ];
    // 1 Gbit/s as 100 %.
    let net_range = Range { min: 0.0, max: 125_000_000.0 };
    for iface in net_ifaces() {
        for (dir, d) in [("rx", NetDirection::Rx), ("tx", NetDirection::Tx)] {
            let src = Source::Net { iface: iface.clone(), direction: d };
            sources.push((format!("net {iface} {dir}"), src, net_range));
        }
    }
    for (id, _) in hwmon::temp_sensors(Path::new(source::SYS_ROOT)) {
        sources.push((format!("temp {id}"), Source::Temp { sensor: id }, Range::default()));
    }
    for (vname, vendor) in [("amd", GpuVendor::Amd), ("nvidia", GpuVendor::Nvidia)] {
        for (mname, metric) in [("load", GpuMetric::Load), ("memory", GpuMetric::Memory), ("temp", GpuMetric::Temp)] {
            let src = Source::Gpu { vendor, index: 0, metric };
            sources.push((format!("gpu {vname} 0 {mname}"), src, Range::default()));
        }
    }

    let mut samplers: Vec<(String, Range, Box<dyn Sampler>)> = Vec::new();
    for (name, src, range) in sources {
        match source::open(&src) {
            Ok(s) => samplers.push((name, range, s)),
            Err(e) => println!("{name:<32} open failed: {e}"),
        }
    }

    for round in 1..=5 {
        sleep(Duration::from_secs(1));
        println!("--- sample {round}");
        for (name, range, s) in &mut samplers {
            match s.sample() {
                Ok(Some(v)) => match source::percent(v, range) {
                    Ok(p) => println!("{name:<32} {v:>14.2}  {p:>3} %"),
                    Err(e) => println!("{name:<32} {v:>14.2}  error: {e}"),
                },
                Ok(None) => println!("{name:<32} {:>14}", "-"),
                Err(e) => println!("{name:<32} error: {e}"),
            }
        }
    }
    let _ = std::fs::remove_file(&value_file);
}

fn net_ifaces() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir("/sys/class/net")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n != "lo")
        .collect();
    v.sort();
    v
}
