//! GPU load for the stats overlay: the `fdinfo` parser, the per-GPU totals and the shares.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::time::Duration;

use jff_wm::feature::gpu_load::read_from;
use jff_wm::primitives::gpu_load::{group, parse_fdinfo, Device, Sampler};

/// What amdgpu writes for a client that has drawn a bit.
const AMDGPU: &str = "pos:\t0\nflags:\t02000002\nmnt_id:\t27\nino:\t322\n\
drm-driver:\tamdgpu\ndrm-client-id:\t35\ndrm-pdev:\t0000:03:00.0\npasid:\t32770\n\
drm-memory-vram:\t2048 KiB\ndrm-memory-gtt: \t512 KiB\ndrm-memory-cpu: \t0 KiB\n\
amd-memory-visible-vram:\t2048 KiB\n\
drm-engine-gfx:\t1000000 ns\ndrm-engine-compute:\t0 ns\n\
drm-engine-enc:\t300 ns\ndrm-engine-enc:\t200 ns\n";

fn device(pdev: &str, gfx_ns: u64) -> Device {
    Device {
        pdev: pdev.into(),
        driver: "amdgpu".into(),
        engines: BTreeMap::from([("gfx".to_owned(), gfx_ns)]),
        memory: BTreeMap::new(),
        busy: None,
    }
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[test]
fn the_amdgpu_fdinfo_is_read() {
    let client = parse_fdinfo(AMDGPU).unwrap();
    assert_eq!(client.id, 35);
    assert_eq!(client.driver, "amdgpu");
    assert_eq!(client.pdev, "0000:03:00.0");
    assert_eq!(client.engines["gfx"], 1_000_000);
    assert_eq!(client.engines["compute"], 0);
    // a name listed twice adds up
    assert_eq!(client.engines["enc"], 500);
    // the old `drm-memory-` names count, and the `amd-` keys are not memory regions
    assert_eq!(client.memory["vram"], 2048);
    assert_eq!(client.memory["gtt"], 512);
    assert!(!client.memory.contains_key("visible-vram"));
}

#[test]
fn memory_is_in_kib_whatever_the_unit_and_the_new_name_wins() {
    let text = "drm-driver:\txe\ndrm-client-id:\t7\n\
drm-resident-vram0:\t3 MiB\ndrm-memory-vram0:\t1 KiB\ndrm-resident-system:\t4096\n";
    let client = parse_fdinfo(text).unwrap();
    assert_eq!(client.memory["vram0"], 3072);
    assert_eq!(client.memory["system"], 4);
    assert_eq!(client.pdev, "");
}

#[test]
fn engine_capacity_is_not_time() {
    let text = "drm-driver:\ti915\ndrm-client-id:\t1\n\
drm-engine-render:\t10 ns\ndrm-engine-capacity-render:\t2\n";
    let client = parse_fdinfo(text).unwrap();
    assert_eq!(client.engines.len(), 1);
    assert_eq!(client.engines["render"], 10);
}

#[test]
fn a_file_that_is_not_a_drm_client_is_skipped() {
    assert_eq!(parse_fdinfo("pos:\t0\nflags:\t02\n"), None);
    assert_eq!(parse_fdinfo("drm-driver:\tamdgpu\n"), None);
    assert_eq!(parse_fdinfo("drm-client-id:\t3\n"), None);
    assert_eq!(parse_fdinfo(""), None);
    // garbage in a number is no number
    let text = "drm-driver:\tamdgpu\ndrm-client-id:\t3\ndrm-engine-gfx:\tlots ns\n";
    assert!(parse_fdinfo(text).unwrap().engines.is_empty());
}

#[test]
fn clients_are_added_up_per_gpu_and_a_duplicated_file_counts_once() {
    let a = parse_fdinfo(AMDGPU).unwrap();
    let mut b = parse_fdinfo(AMDGPU).unwrap();
    b.id = 36;
    b.engines.insert("gfx".into(), 4_000_000);
    let mut other = parse_fdinfo(AMDGPU).unwrap();
    other.id = 1;
    other.pdev = "0000:0a:00.0".into();
    let busy = BTreeMap::from([("0000:03:00.0".to_owned(), 41)]);
    // `a` is there twice, as a dup()ed file is
    let devices = group(vec![a.clone(), b, a, other], &busy);
    assert_eq!(devices.len(), 2);
    let first = devices.iter().find(|d| d.pdev == "0000:03:00.0").unwrap();
    assert_eq!(first.engines["gfx"], 5_000_000);
    assert_eq!(first.memory["vram"], 4096);
    assert_eq!(first.busy, Some(41));
    let second = devices.iter().find(|d| d.pdev == "0000:0a:00.0").unwrap();
    assert_eq!(second.engines["gfx"], 1_000_000);
    assert_eq!(second.busy, None);
}

#[test]
fn the_share_is_the_engine_time_over_the_time_between_readings() {
    let mut sampler = Sampler::default();
    // one reading is nothing to tell a share by
    let first = sampler.push(ms(1000), vec![device("0000:03:00.0", 5_000_000)]);
    assert_eq!(first[0].engines, None);
    // 25 ms of gfx in 250 ms
    let second = sampler.push(ms(1250), vec![device("0000:03:00.0", 30_000_000)]);
    let engines = second[0].engines.clone().unwrap();
    assert_eq!(engines.len(), 1);
    assert_eq!(engines[0].0, "gfx");
    assert!((engines[0].1 - 0.1).abs() < 1e-9, "{engines:?}");
}

#[test]
fn old_readings_fall_out_of_the_span() {
    let mut sampler = Sampler::default();
    // busy at the start, then nothing for longer than the span
    sampler.push(ms(0), vec![device("p", 0)]);
    sampler.push(ms(500), vec![device("p", 500_000_000)]);
    let mut last = Vec::new();
    for step in 1..=12 {
        last = sampler.push(ms(500 + step * 250), vec![device("p", 500_000_000)]);
    }
    let share = last[0].engines.as_ref().unwrap()[0].1;
    assert!(share < 1e-9, "{share}");
}

#[test]
fn a_counter_that_goes_down_is_no_negative_share() {
    // a client closed its file: the total is smaller than before
    let mut sampler = Sampler::default();
    sampler.push(ms(0), vec![device("p", 9_000_000)]);
    let out = sampler.push(ms(250), vec![device("p", 1_000_000)]);
    assert_eq!(out[0].engines.as_ref().unwrap()[0].1, 0.0);
}

#[test]
fn a_gpu_that_shows_up_later_is_counted_from_nothing() {
    let mut sampler = Sampler::default();
    sampler.push(ms(0), vec![device("a", 0)]);
    let out = sampler.push(ms(1000), vec![device("a", 0), device("b", 100_000_000)]);
    assert_eq!(out.len(), 2);
    let b = out.iter().find(|g| g.pdev == "b").unwrap();
    assert!((b.engines.as_ref().unwrap()[0].1 - 0.1).abs() < 1e-9);
}

#[test]
fn a_clock_that_went_back_starts_over() {
    let mut sampler = Sampler::default();
    sampler.push(ms(5000), vec![device("p", 1_000)]);
    let out = sampler.push(ms(100), vec![device("p", 2_000)]);
    assert_eq!(out[0].engines, None);
}

#[test]
fn clear_forgets_the_readings() {
    let mut sampler = Sampler::default();
    sampler.push(ms(0), vec![device("p", 0)]);
    sampler.clear();
    assert_eq!(
        sampler.push(ms(250), vec![device("p", 10)])[0].engines,
        None
    );
}

#[test]
fn only_the_drm_files_of_the_process_are_read() {
    let root = std::env::temp_dir().join(format!("jff-gpu-load-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let (fds, info, pci) = (root.join("fd"), root.join("fdinfo"), root.join("pci"));
    for dir in [&fds, &info, &pci.join("0000:03:00.0")] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(pci.join("0000:03:00.0/gpu_busy_percent"), "37\n").unwrap();
    // the render node, the same file again, the card, and something that is not DRM at all
    for (fd, target) in [
        ("3", "/dev/dri/renderD128"),
        ("4", "/dev/dri/renderD128"),
        ("5", "/dev/dri/card1"),
        ("6", "/dev/null"),
    ] {
        symlink(target, fds.join(fd)).unwrap();
        fs::write(info.join(fd), AMDGPU).unwrap();
    }
    // the card is another client of the same GPU, with only memory
    fs::write(
        info.join("5"),
        "drm-driver:\tamdgpu\ndrm-client-id:\t40\ndrm-pdev:\t0000:03:00.0\n\
drm-memory-vram:\t1024 KiB\ndrm-engine-gfx:\t0 ns\n",
    )
    .unwrap();
    // fd 6 is not a DRM node: its fdinfo must not be looked at, even though it parses
    let devices = read_from(&fds, &info, &pci);
    let _ = fs::remove_dir_all(&root);
    assert_eq!(devices.len(), 1);
    let gpu = &devices[0];
    assert_eq!(gpu.pdev, "0000:03:00.0");
    assert_eq!(gpu.busy, Some(37));
    // client 35 once (two files), client 40 once
    assert_eq!(gpu.engines["gfx"], 1_000_000);
    assert_eq!(gpu.memory["vram"], 2048 + 1024);
}

#[test]
fn nothing_to_read_is_no_gpu() {
    let missing = std::env::temp_dir().join("jff-gpu-load-missing");
    assert!(read_from(&missing, &missing, &missing).is_empty());
}
