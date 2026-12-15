//! Reading the GPU load for the stats overlay: the `fdinfo` of every DRM file jff has open and
//! the whole-GPU busy figure the driver keeps in sysfs. What the numbers mean and how a share is
//! worked out is in `primitives/gpu_load.rs`.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::primitives::gpu_load::{group, parse_fdinfo, Client, Device};

/// The GPUs jff has clients on, as they are now.
pub fn read() -> Vec<Device> {
    read_from(
        Path::new("/proc/self/fd"),
        Path::new("/proc/self/fdinfo"),
        Path::new("/sys/bus/pci/devices"),
    )
}

/// [`read`] with the places to look in, so a test can put its own there.
pub fn read_from(fd_dir: &Path, fdinfo_dir: &Path, pci_dir: &Path) -> Vec<Device> {
    let Ok(entries) = fs::read_dir(fd_dir) else {
        return Vec::new();
    };
    let mut clients: Vec<Client> = Vec::new();
    for entry in entries.flatten() {
        // sockets, pipes and files are skipped on the link alone, the fdinfo is only read for
        // the DRM nodes
        let Ok(target) = fs::read_link(entry.path()) else {
            continue;
        };
        if !target.starts_with("/dev/dri/") {
            continue;
        }
        let Ok(text) = fs::read_to_string(fdinfo_dir.join(entry.file_name())) else {
            continue;
        };
        if let Some(client) = parse_fdinfo(&text) {
            clients.push(client);
        }
    }
    let mut busy = BTreeMap::new();
    for client in &clients {
        // the address comes from the kernel, but it ends up in a path
        let sane = !client.pdev.is_empty()
            && client
                .pdev
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.');
        if !sane || busy.contains_key(&client.pdev) {
            continue;
        }
        let file = pci_dir.join(&client.pdev).join("gpu_busy_percent");
        if let Some(percent) = fs::read_to_string(file)
            .ok()
            .and_then(|text| text.trim().parse::<u8>().ok())
        {
            busy.insert(client.pdev.clone(), percent.min(100));
        }
    }
    group(clients, &busy)
}
