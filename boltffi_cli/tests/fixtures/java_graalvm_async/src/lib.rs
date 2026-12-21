boltffi::scaffolding!();

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use boltffi::*;

struct WakeFromThread {
    woken: Arc<AtomicBool>,
    spawned: bool,
}

impl Future for WakeFromThread {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.woken.load(Ordering::Acquire) {
            return Poll::Ready(());
        }
        if !self.spawned {
            self.spawned = true;
            let woken = Arc::clone(&self.woken);
            let waker = cx.waker().clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                woken.store(true, Ordering::Release);
                waker.wake();
            });
        }
        Poll::Pending
    }
}

#[export]
pub async fn async_add(left: i32, right: i32) -> i32 {
    left.wrapping_add(right)
}

#[export]
pub async fn async_echo(value: String) -> String {
    format!("Echo: {value}")
}

#[export]
pub async fn async_double_all(values: Vec<i32>) -> Vec<i32> {
    values.into_iter().map(|value| value * 2).collect()
}

#[export]
pub async fn async_find_positive(values: Vec<i32>) -> Option<i32> {
    values.into_iter().find(|value| *value > 0)
}

#[export]
pub async fn async_fallible(value: i32) -> Result<i32, String> {
    if value < 0 {
        Err("negative".to_owned())
    } else {
        Ok(value * 2)
    }
}

#[export]
pub async fn async_pending(value: i32) -> i32 {
    WakeFromThread {
        woken: Arc::new(AtomicBool::new(false)),
        spawned: false,
    }
    .await;
    value + 1
}
