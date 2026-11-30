#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use camino::Utf8PathBuf;
use sable_core::{Game, GameId, RunnerKind};
use sable_db::Db;
use sable_db::repo::games;

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_readers_and_writer_burst_never_hit_busy() {
    let dir = tempfile::tempdir().unwrap();
    let path = Utf8PathBuf::from_path_buf(dir.path().join("library.db")).unwrap();
    let db = Db::open(&path).unwrap();

    let seed: Vec<GameId> = (0..20).map(|_| GameId::new()).collect();
    let seed_ids = seed.clone();
    db.write(move |tx| {
        for (i, id) in seed_ids.iter().enumerate() {
            let mut g = Game::new(&format!("Seed {i}"), RunnerKind::Wine, "windows", 0);
            g.id = *id;
            games::insert(tx, &g)?;
        }
        Ok(())
    })
    .await
    .unwrap();

    let errors = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    for task in 0..50usize {
        let db = db.clone();
        let errors = errors.clone();
        let seed = seed.clone();
        handles.push(tokio::spawn(async move {
            for round in 0..20usize {
                let result = if task % 2 == 0 {
                    let title = format!("Game {task}-{round}");
                    let target = seed[(task + round) % seed.len()];
                    db.write(move |tx| {
                        let mut g = Game::new(&title, RunnerKind::LinuxNative, "linux", 0);
                        g.slug = games::unique_slug(tx, &g.slug)?;
                        games::insert(tx, &g)?;
                        games::add_playtime(tx, target, 1, 1)?;
                        Ok(())
                    })
                    .await
                } else {
                    db.read(|c| {
                        let all = games::list(c)?;
                        assert!(all.len() >= 20);
                        Ok(())
                    })
                    .await
                };
                if let Err(err) = result {
                    eprintln!("task {task} round {round}: {err}");
                    errors.fetch_add(1, Ordering::SeqCst);
                }
            }
        }));
    }
    for handle in handles {
        handle.await.unwrap();
    }

    assert_eq!(errors.load(Ordering::SeqCst), 0);
    let total = db.read(games::count).await.unwrap();
    assert_eq!(total, 20 + 25 * 20);
    let playtime: i64 = db
        .read(|c| Ok(c.query_row("SELECT SUM(playtime_seconds) FROM games", [], |r| r.get(0))?))
        .await
        .unwrap();
    assert_eq!(playtime, 25 * 20);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn second_process_handle_on_same_file_sees_committed_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = Utf8PathBuf::from_path_buf(dir.path().join("library.db")).unwrap();
    let a = Db::open(&path).unwrap();
    let b = Db::open(&path).unwrap();
    let mut handles = Vec::new();
    for i in 0..25 {
        let db = if i % 2 == 0 { a.clone() } else { b.clone() };
        handles.push(tokio::spawn(async move {
            db.write(move |tx| {
                games::insert(
                    tx,
                    &Game::new(&format!("Shared {i}"), RunnerKind::Wine, "windows", 0),
                )
            })
            .await
        }));
    }
    for h in handles {
        h.await.unwrap().unwrap();
    }
    assert_eq!(a.read(games::count).await.unwrap(), 25);
    assert_eq!(b.read(games::count).await.unwrap(), 25);
}

#[test]
fn handles_opening_a_fresh_database_together_all_succeed() {
    for _ in 0..20 {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(dir.path().join("library.db")).unwrap();
        let barrier = Arc::new(std::sync::Barrier::new(3));
        let handles: Vec<_> = (0..3)
            .map(|_| {
                let (path, barrier) = (path.clone(), barrier.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    Db::open(&path).map(drop)
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap().unwrap();
        }
    }
}
