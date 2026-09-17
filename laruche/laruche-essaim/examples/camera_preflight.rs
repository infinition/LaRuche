//! Preflight outside any benchmark: does the native `camera` tool work on this machine
//! (device present, macOS permission granted to this binary)? Lists cameras, takes one
//! frame, and checks that the frame is a real image. Nothing is recorded anywhere.
//!
//! Mandatory before any attempt that depends on the camera: a capture that blocks or
//! returns nothing must be found here, in seconds and at no provider cost, and never by
//! a benchmark mission. Exit status is 0 only when a decodable frame came back.

use base64::Engine;
use laruche_essaim::abeille::{AbeilleRegistry, ContextExecution};
use laruche_essaim::abeilles::enregistrer_abeilles_builtin;
use serde_json::json;
use std::time::Duration;

/// A capture that never returns is the failure mode this preflight exists to catch, so it
/// is bounded here rather than left to hang like the tool call in attempt d1-pilot-a2.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(30);

fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || bytes[..8] != [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return None;
    }
    let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((w, h))
}

#[tokio::main]
async fn main() {
    let registry = AbeilleRegistry::new();
    enregistrer_abeilles_builtin(&registry);
    let camera = registry.get("camera").expect("camera tool not registered in this build");
    let ctx = ContextExecution::default();

    let list = camera.executer(json!({"action": "list"}), &ctx).await.expect("list failed");
    println!("list:    success={} output={}", list.success, list.output.trim());
    if !list.success {
        eprintln!("PREFLIGHT FAIL: the tool does not list any camera");
        std::process::exit(1);
    }

    let shot = match tokio::time::timeout(CAPTURE_TIMEOUT, camera.executer(json!({"action": "capture"}), &ctx)).await {
        Err(_) => {
            eprintln!("PREFLIGHT FAIL: capture did not return within {:?}. The device is listed but the capture path is blocked; no attempt may start.", CAPTURE_TIMEOUT);
            std::process::exit(1);
        }
        Ok(r) => r.expect("capture failed"),
    };

    let decoded: Vec<Vec<u8>> = shot
        .images
        .iter()
        .filter_map(|i| base64::engine::general_purpose::STANDARD.decode(i).ok())
        .collect();
    let dims: Vec<(u32, u32)> = decoded.iter().filter_map(|b| png_dimensions(b)).collect();
    let bytes: usize = decoded.iter().map(|b| b.len()).sum();
    println!("capture: success={} images={} decoded_bytes={} png={:?}", shot.success, shot.images.len(), bytes, dims);

    // Returning is not enough: the frame has to be a real image with real pixels.
    let ok = shot.success && !dims.is_empty() && dims.iter().all(|(w, h)| *w > 0 && *h > 0) && bytes > 1024;
    if !ok {
        eprintln!("PREFLIGHT FAIL: no decodable non-empty PNG frame came back; no attempt may start.");
        std::process::exit(1);
    }
    println!("PREFLIGHT OK: {} frame(s), {}x{}, {} bytes", dims.len(), dims[0].0, dims[0].1, bytes);
}
