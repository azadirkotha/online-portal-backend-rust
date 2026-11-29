//! Ad impressions and clicks are counted in memory and written to the database in batches,
//! exactly like article views (see cache.rs): one UPDATE per ad per interval, not one per visit.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sqlx::MySqlPool;

const MAX_DISTINCT_PENDING: usize = 10_000;

#[derive(Clone, Default)]
pub struct AdCounter {
    /// ad id -> (impressions, clicks) waiting to be saved
    pending: Arc<Mutex<HashMap<i32, (u32, u32)>>>,
    flushed_impressions: Arc<AtomicU64>,
    flushed_clicks: Arc<AtomicU64>,
}

impl AdCounter {
    fn bump(&self, id: i32, impressions: u32, clicks: u32) {
        if id <= 0 {
            return;
        }
        let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= MAX_DISTINCT_PENDING && !map.contains_key(&id) {
            return;
        }
        let e = map.entry(id).or_insert((0, 0));
        e.0 += impressions;
        e.1 += clicks;
    }

    pub fn impression(&self, id: i32) {
        self.bump(id, 1, 0);
    }

    pub fn click(&self, id: i32) {
        self.bump(id, 0, 1);
    }

    pub fn pending_total(&self) -> (u64, u64) {
        let map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        map.values().fold((0, 0), |a, v| (a.0 + v.0 as u64, a.1 + v.1 as u64))
    }

    pub fn flushed_total(&self) -> (u64, u64) {
        (self.flushed_impressions.load(Ordering::Relaxed), self.flushed_clicks.load(Ordering::Relaxed))
    }

    fn take(&self) -> HashMap<i32, (u32, u32)> {
        std::mem::take(&mut *self.pending.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

pub async fn flush(pool: &MySqlPool, counter: &AdCounter) {
    for (id, (imp, clk)) in counter.take() {
        match sqlx::query("UPDATE ads SET impressions = impressions + ?, clicks = clicks + ? WHERE id = ?")
            .bind(imp)
            .bind(clk)
            .bind(id)
            .execute(pool)
            .await
        {
            Ok(_) => {
                counter.flushed_impressions.fetch_add(imp as u64, Ordering::Relaxed);
                counter.flushed_clicks.fetch_add(clk as u64, Ordering::Relaxed);
            }
            Err(e) => {
                eprintln!("ad counter flush failed for ad {id}: {e}");
                counter.bump(id, imp, clk); // keep them for the next round
            }
        }
    }
}

pub fn spawn_flusher(pool: MySqlPool, counter: AdCounter, every: Duration) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(every);
        tick.tick().await;
        loop {
            tick.tick().await;
            flush(&pool, &counter).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_and_ignores_bad_ids() {
        let c = AdCounter::default();
        for _ in 0..5 {
            c.impression(3);
        }
        c.click(3);
        c.click(3);
        c.impression(0);
        c.click(-1);
        assert_eq!(c.pending_total(), (5, 2));
        let taken = c.take();
        assert_eq!(taken.get(&3), Some(&(5, 2)));
        assert_eq!(c.pending_total(), (0, 0));
    }

    #[test]
    fn memory_is_bounded() {
        let c = AdCounter::default();
        for id in 1..=(MAX_DISTINCT_PENDING as i32 + 50) {
            c.impression(id);
        }
        assert!(c.pending.lock().unwrap().len() <= MAX_DISTINCT_PENDING);
    }
}
