//! 可唤醒 tick 骨架的单元用例：假 tick、假标记，时长取毫秒级。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::*;

/// 测试用轮询与静置时长。
const POLL: Duration = Duration::from_millis(20);

/// 假调度器状态：记每轮的（首轮标志, 取到的标记值）与开轮时刻；`pending`
/// 是「库里」的标记；`outages` = 接下来几次取标记要报错的次数；
/// `reseed_with` = 取到标记后立刻再放一枚（模拟静置期内新到的）。
#[derive(Default)]
struct Fake {
    rounds: Vec<(bool, Option<String>)>,
    started: Vec<Instant>,
    pending: Option<String>,
    outages: u32,
    probes: Vec<Instant>,
    reseed_with: Option<&'static str>,
}

/// 起循环、按 `script` 摆布状态、等 `wait` 后收回记录。定时轮取 3600 秒——
/// 观察窗内只有开机那一轮定时轮。
async fn run(
    min_gap: Duration,
    initial: Option<&str>,
    outages: u32,
    script: impl FnOnce(&Arc<Mutex<Fake>>) + Send + 'static,
    wait: Duration,
) -> (Vec<(bool, Option<String>)>, Vec<Instant>, Vec<Instant>) {
    let shared = Arc::new(Mutex::new(Fake {
        pending: initial.map(str::to_string),
        outages,
        ..Default::default()
    }));
    let task = spawn_tick_loop_with_wake(
        "fake",
        3600,
        WakePoll {
            poll: POLL,
            settle: POLL,
            min_gap,
        },
        "fake scheduler: tick failed",
        {
            let shared = Arc::clone(&shared);
            move || Some(shared)
        },
        |st: &mut Arc<Mutex<Fake>>, first, marker| {
            let mut f = st.lock().unwrap();
            f.started.push(Instant::now());
            f.rounds.push((first, marker.map(str::to_string)));
            boxed(async { Ok(()) })
        },
        |st: &mut Arc<Mutex<Fake>>| {
            let taken = {
                let mut f = st.lock().unwrap();
                f.probes.push(Instant::now());
                if f.outages > 0 {
                    f.outages -= 1;
                    Err(anyhow::anyhow!("库连不上"))
                } else {
                    let taken = f.pending.take();
                    if taken.is_some() {
                        f.pending = f.reseed_with.take().map(str::to_string);
                    }
                    Ok(taken)
                }
            };
            boxed_wake(async move { taken })
        },
    );
    script(&shared);
    tokio::time::sleep(wait).await;
    task.abort();
    let f = shared.lock().unwrap();
    (f.rounds.clone(), f.started.clone(), f.probes.clone())
}

/// 稍后往「库里」放一枚标记。
fn mark_after(f: &Arc<Mutex<Fake>>, wait: Duration, marker: &'static str) {
    let f = Arc::clone(f);
    tokio::spawn(async move {
        tokio::time::sleep(wait).await;
        f.lock().unwrap().pending = Some(marker.to_string());
    });
}

/// 取到标记 → 多开一轮，标记值交给 tick；首轮是定时轮。
#[tokio::test]
async fn a_marker_runs_an_extra_round_carrying_its_value() {
    let (rounds, _, _) = run(
        Duration::ZERO,
        None,
        0,
        |f| mark_after(f, Duration::from_millis(80), "w1"),
        Duration::from_millis(400),
    )
    .await;
    assert_eq!(rounds, vec![(true, None), (false, Some("w1".into()))]);
}

/// 没有标记就不多开轮（轮询在跑：探测次数持续增长）。
#[tokio::test]
async fn no_marker_means_no_extra_round() {
    let (rounds, _, probes) =
        run(Duration::ZERO, None, 0, |_| {}, Duration::from_millis(200)).await;
    assert_eq!(rounds, vec![(true, None)]);
    assert!(probes.len() >= 3, "轮询照常在探测：{}", probes.len());
}

/// 开机首轮是定时轮，它顺手取走库里残留的标记——之后不再有唤醒轮。
#[tokio::test]
async fn the_timer_round_takes_a_stale_marker() {
    let (rounds, _, _) = run(
        Duration::ZERO,
        Some("stale"),
        0,
        |_| {},
        Duration::from_millis(300),
    )
    .await;
    assert_eq!(
        rounds,
        vec![(true, None)],
        "残留标记被开机首轮取走，不该再开唤醒轮：{rounds:?}"
    );
}

/// 距上一轮开轮不满最小间隔时不探测；标记留在原地，间隔一到就开轮
/// （标记是单槽值：间隔内后到的覆盖先到的，一轮把它们都处理掉）。
#[tokio::test]
async fn a_marker_inside_the_minimum_gap_waits_without_being_dropped() {
    let gap = Duration::from_millis(300);
    let (rounds, started, probes) = run(
        gap,
        None,
        0,
        |f| mark_after(f, Duration::from_millis(80), "w1"),
        Duration::from_millis(900),
    )
    .await;
    assert_eq!(
        rounds,
        vec![(true, None), (false, Some("w1".into()))],
        "间隔内的标记不丢：间隔一到就开唤醒轮"
    );
    let second_gap = started[1] - started[0];
    assert!(
        second_gap >= gap - Duration::from_millis(50),
        "唤醒轮距上一轮开轮不小于最小间隔：{second_gap:?}"
    );
    assert!(
        !probes.iter().any(|p| {
            *p > started[0] + Duration::from_millis(50)
                && *p < started[0] + gap - Duration::from_millis(50)
        }),
        "间隔之内不探测"
    );
}

/// 静置期内新到的标记被静置后的那次取走吸收（值丢弃）：只开一轮唤醒轮。
/// 第二枚在取到第一枚的同一时刻放回「库」——等价于静置期内的任意时刻。
#[tokio::test]
async fn a_marker_arriving_during_settle_is_absorbed() {
    let (rounds, _, _) = run(
        Duration::ZERO,
        None,
        0,
        |f| {
            f.lock().unwrap().reseed_with = Some("late");
            mark_after(f, Duration::from_millis(80), "w1");
        },
        Duration::from_millis(500),
    )
    .await;
    assert_eq!(
        rounds,
        vec![(true, None), (false, Some("w1".into()))],
        "静置期内的 late 被吸收：不开第二轮，标记值仍是第一次取到的"
    );
}

/// 取标记报错：只告警，循环存活，下一个轮询点接着取。
#[tokio::test]
async fn probe_errors_do_not_kill_the_loop() {
    let (rounds, _, _) = run(
        Duration::ZERO,
        None,
        3,
        |f| mark_after(f, Duration::from_millis(80), "w1"),
        Duration::from_millis(500),
    )
    .await;
    assert_eq!(rounds, vec![(true, None), (false, Some("w1".into()))]);
}
