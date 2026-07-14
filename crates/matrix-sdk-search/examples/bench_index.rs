//! Standalone benchmark for RoomIndex: indexing throughput, on-disk size, and
//! query latency, run natively on macOS (no iOS/FFI involved) to get a first
//! read on the cost of matrix-sdk-search before wiring it into a client.
//!
//! Usage: cargo run --release --example bench_index -p matrix-sdk-search -- <mode> <event_count>
//! Modes:
//!   single       - one execute() (one Tantivy commit) per event — the live,
//!                  one-message-arrives-at-a-time steady-state cost.
//!   bulk         - one bulk_execute() (one commit) for the whole batch —
//!                  the initial-backfill / catch-up-sync cost.
//!   steady-state - bulk-build (event_count - 1) events, then time exactly
//!                  one more single execute() against the warm index — the
//!                  realistic "new message arrives in an established room" cost.
//! Wrap with `/usr/bin/time -l` to also capture peak RSS.

use std::{env, time::Instant};

use matrix_sdk_search::index::{RoomIndexOperation, builder::RoomIndexBuilder};
use matrix_sdk_test::event_factory::EventFactory;
use ruma::{EventId, UserId, events::AnySyncMessageLikeEvent, room_id};

const SENDERS: &[&str] = &["@alice:localhost", "@bob:localhost", "@agent-os:localhost", "@carol:localhost"];

/// A mix of short and medium-length messages, similar in shape to a chat
/// room (mostly short lines, occasional longer paragraphs from agent turns).
fn sample_text(i: usize) -> String {
    match i % 6 {
        0 => "好的,收到".to_string(),
        1 => format!("差事 #{i} 已完成,请确认下一步安排"),
        2 => "批准".to_string(),
        3 => format!(
            "关于标的 #{i} 的进展说明:当前阶段已验证核心假设,success_metrics 三项中两项达标,\
             还剩一项需要更多真实数据支撑,建议继续观察一周再决定是否推进到下一阶段。"
        ),
        4 => format!("司天台告警 #{i}:新加坡地区网络延迟超过阈值,请值班同学确认新加坡机房状态。"),
        _ => format!("@提及 请查看差事 #{i} 的请旨卡片,涉及权限变更,需要你确认"),
    }
}

fn make_operation(senders: &[ruma::OwnedUserId], i: usize) -> RoomIndexOperation {
    let room_id = room_id!("!bench_room:localhost");
    let sender = &senders[i % senders.len()];
    let event_id = EventId::parse(format!("$bench_event_{i}:localhost")).expect("valid event id");

    let f = EventFactory::new().room(room_id).sender(sender);
    let event = f.text_msg(sample_text(i)).event_id(&event_id).into_any_sync_message_like_event();

    let AnySyncMessageLikeEvent::RoomMessage(ev) = event else {
        panic!("unexpected event type");
    };
    let ev = ev.as_original().expect("event should be original").clone();
    RoomIndexOperation::Add(ev)
}

fn main() {
    let mode = env::args().nth(1).unwrap_or_else(|| "single".to_string());
    let event_count: usize = env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(10_000);

    let room_id = room_id!("!bench_room:localhost");
    let tmp_dir = tempfile::tempdir().expect("failed to create tempdir");
    let index_path = tmp_dir.path().to_path_buf();
    let senders: Vec<_> = SENDERS.iter().map(|s| UserId::parse(*s).expect("valid user id")).collect();

    println!("mode={mode} event_count={event_count} path={}", index_path.display());

    let mut index =
        RoomIndexBuilder::new_on_disk(index_path.clone(), room_id).unencrypted().build().expect("failed to build index");

    match mode.as_str() {
        "single" => {
            let start = Instant::now();
            for i in 0..event_count {
                index.execute(make_operation(&senders, i)).expect("failed to add event to index");
                if i % 100 == 0 && i > 0 {
                    println!("  ... {i} events committed, elapsed {:?}", start.elapsed());
                }
            }
            let duration = start.elapsed();
            println!("[single] indexed {event_count} events in {duration:?} ({:?}/event)", duration / event_count as u32);
        }
        "bulk" => {
            let ops: Vec<_> = (0..event_count).map(|i| make_operation(&senders, i)).collect();
            let start = Instant::now();
            index.bulk_execute(ops).expect("bulk execute failed");
            let duration = start.elapsed();
            println!("[bulk] indexed {event_count} events in {duration:?} ({:?}/event)", duration / event_count as u32);
        }
        "steady-state" => {
            let backfill = event_count.saturating_sub(1);
            let ops: Vec<_> = (0..backfill).map(|i| make_operation(&senders, i)).collect();
            let bulk_start = Instant::now();
            index.bulk_execute(ops).expect("bulk execute failed");
            println!("[steady-state] bulk-built {backfill} events (warm-up) in {:?}", bulk_start.elapsed());

            let single_start = Instant::now();
            index.execute(make_operation(&senders, backfill)).expect("failed to add event to index");
            println!(
                "[steady-state] ONE new message committed against a {backfill}-event index in {:?}",
                single_start.elapsed()
            );
        }
        other => panic!("unknown mode {other:?}, expected single|bulk|steady-state"),
    }

    // Query latency, averaged over a few representative queries.
    let queries = [
        "差事",
        "标的",
        "批准",
        "success_metrics",
        "不存在的词随便",
        "新加坡",
        "新",
        "加",
        "坡",
        "完成",
        "已完成",
        "确认",
        "变更",
        "更",
        "权限变更",
        "变",
    ];
    for query in queries {
        let search_start = Instant::now();
        // High limit so we see the true total number of matches, not a page cap.
        let results = index.search(query, 100_000, None).expect("search failed");
        let search_duration = search_start.elapsed();
        println!("query {query:?}: {} results in {search_duration:?}", results.len());
    }

    // On-disk size of the index directory.
    let size = dir_size(&index_path);
    println!("On-disk index size: {} bytes ({:.2} MB)", size, size as f64 / 1_048_576.0);
}

fn dir_size(path: &std::path::Path) -> u64 {
    let mut total = 0;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                total += dir_size(&path);
            } else if let Ok(metadata) = entry.metadata() {
                total += metadata.len();
            }
        }
    }
    total
}
