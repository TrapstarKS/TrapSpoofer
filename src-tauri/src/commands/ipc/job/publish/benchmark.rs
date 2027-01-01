//! A short companion to the sustained benchmark. This exercises local staging,
//! SQLite receipts, the real publish scheduler, a 40 ms multipart POST and an
//! inline approved receipt. It does not measure live Roblox throughput.
use super::{Fixture, Mode};
use serde_json::json;
use std::collections::HashSet;
use std::time::Instant;

const FILES: usize = 32;
const FILE_BYTES: usize = 64 * 1024;

#[tokio::test]
#[ignore = "loopback throughput measurement, run explicitly with --ignored --nocapture"]
async fn local_upload_throughput() {
    for workers in [1, 2, 4] {
        let mut rates = Vec::new();
        for _ in 0..3 {
            let fixture = Fixture::new(Mode::FastBenchmark, json!({})).await;
            fixture.create_limit.configure(workers, 100);
            let files = (0..FILES)
                .map(|i| {
                    let mut payload = vec![i as u8; FILE_BYTES];
                    payload[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
                    fixture.file(&format!("{i}.png"), &payload)
                })
                .collect::<Vec<_>>();
            let start = Instant::now();
            let results = fixture.run(&files).await;
            let elapsed = start.elapsed().as_secs_f64();
            let ids = results
                .iter()
                .map(|r| {
                    assert_eq!(r["success"], true, "{r:?}");
                    assert_eq!(r["cacheHit"], false);
                    r["assetId"].as_str().expect("confirmed ID")
                })
                .collect::<HashSet<_>>();
            assert_eq!(ids.len(), FILES);
            let log = fixture.state.log.lock().expect("log");
            assert_eq!(log.posts.len(), FILES);
            assert_eq!(log.metadata_checks, 0);
            assert!(log.max_creating <= workers as usize);
            rates.push(ids.len() as f64 / elapsed);
        }
        rates.sort_by(f64::total_cmp);
        println!("workers={workers} files={FILES} bytes/file={FILE_BYTES} median={:.2} uploads/s samples={rates:.2?}", rates[1]);
    }
}
