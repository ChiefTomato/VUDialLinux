//! Read every data source available on this machine 5 times, 1 s apart, and
//! print the raw value and the needle percentage for the default range.
//! Read-only; drives no dial.
//!
//! Usage: cargo run -p vudial-core --example sources

use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::Duration;

use vudial_core::config::{
    DiskIoMetric, GpuMetric, GpuVendor, NetDirection, PressureResource, PressureScope, Range, Source,
};
use vudial_core::source::{self, Sampler, diskio, hwmon};
use vudial_core::source::hwmon::Channel;

fn main() {
    let value_file = std::env::temp_dir().join(format!("vudial-sources-{}", std::process::id()));
    std::fs::write(&value_file, "37.5\n").unwrap();

    let mut sources: Vec<(String, Source, Range)> = vec![
        ("cpu".into(), Source::Cpu {}, Range::default()),
        ("ram".into(), Source::Ram {}, Range::default()),
        ("swap".into(), Source::Swap {}, Range::default()),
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
    for (rname, resource) in [("cpu", PressureResource::Cpu), ("memory", PressureResource::Memory), ("io", PressureResource::Io)] {
        for (sname, scope) in [("some", PressureScope::Some), ("full", PressureScope::Full)] {
            if resource == PressureResource::Cpu && scope == PressureScope::Full {
                continue;
            }
            let src = Source::Pressure { resource, scope, window: 10 };
            sources.push((format!("pressure {rname} {sname} 10"), src, Range::default()));
        }
    }
    let sys = Path::new(source::SYS_ROOT);
    for dev in diskio::devices(sys) {
        for (mname, metric) in [("read", DiskIoMetric::Read), ("write", DiskIoMetric::Write), ("busy", DiskIoMetric::Busy)] {
            let src = Source::Diskio { device: dev.clone(), metric };
            let range = source::example_range(&src).unwrap();
            sources.push((format!("diskio {dev} {mname}"), src, range));
        }
    }
    for (cname, channel) in
        [("temp", Channel::Temp), ("fan", Channel::Fan), ("power", Channel::Power), ("voltage", Channel::Voltage), ("current", Channel::Current)]
    {
        for (id, _) in hwmon::sensors(sys, channel) {
            let src = match channel {
                Channel::Temp => Source::Temp { sensor: id.clone() },
                Channel::Fan => Source::Fan { sensor: id.clone() },
                Channel::Power => Source::Power { sensor: id.clone() },
                Channel::Voltage => Source::Voltage { sensor: id.clone() },
                Channel::Current => Source::Current { sensor: id.clone() },
            };
            let range = source::example_range(&src).unwrap_or(Range { min: 0.0, max: 2.0 });
            sources.push((format!("{cname} {id}"), src, range));
        }
    }
    for (vname, vendor) in [("amd", GpuVendor::Amd), ("nvidia", GpuVendor::Nvidia)] {
        for (mname, metric) in [
            ("load", GpuMetric::Load),
            ("memory", GpuMetric::Memory),
            ("temp", GpuMetric::Temp),
            ("power", GpuMetric::Power),
            ("fan", GpuMetric::Fan),
        ] {
            let src = Source::Gpu { vendor, index: 0, metric };
            let range = source::example_range(&src).unwrap_or_default();
            sources.push((format!("gpu {vname} 0 {mname}"), src, range));
        }
    }

    let mut samplers: Vec<(String, Range, Box<dyn Sampler>)> = Vec::new();
    for (name, src, range) in sources {
        match source::open(&src) {
            Ok(s) => samplers.push((name, range, s)),
            Err(e) => println!("{name:<40} open failed: {e}"),
        }
    }

    for round in 1..=5 {
        sleep(Duration::from_secs(1));
        println!("--- sample {round}");
        for (name, range, s) in &mut samplers {
            match s.sample() {
                Ok(Some(v)) => match source::percent(v, range) {
                    Ok(p) => println!("{name:<40} {v:>14.2}  {p:>3} %"),
                    Err(e) => println!("{name:<40} {v:>14.2}  error: {e}"),
                },
                Ok(None) => println!("{name:<40} {:>14}", "-"),
                Err(e) => println!("{name:<40} error: {e}"),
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
