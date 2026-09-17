//! Preflight outside any benchmark: does the native `camera` tool work on this machine
//! (device present, macOS permission granted to this binary)? Lists cameras, takes one
//! frame, prints its size. Nothing is recorded anywhere.

use laruche_essaim::abeille::{AbeilleRegistry, ContextExecution};
use laruche_essaim::abeilles::enregistrer_abeilles_builtin;
use serde_json::json;

#[tokio::main]
async fn main() {
    let registry = AbeilleRegistry::new();
    enregistrer_abeilles_builtin(&registry);
    let camera = registry.get("camera").expect("camera tool not registered in this build");
    let ctx = ContextExecution::default();
    let list = camera.executer(json!({"action": "list"}), &ctx).await.expect("list failed");
    println!("list: success={} output={}", list.success, list.output);
    let shot = camera.executer(json!({"action": "capture"}), &ctx).await.expect("capture failed");
    let bytes: usize = shot.images.iter().map(|i| i.len()).sum();
    println!("capture: success={} images={} base64_bytes={} output={}", shot.success, shot.images.len(), bytes, shot.output.chars().take(200).collect::<String>());
}
