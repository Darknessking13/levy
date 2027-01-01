use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

#[no_mangle]
pub extern "C" fn levy_bench(n: i64, seed: i64) -> i64 {
    let queue = Arc::new((Mutex::new(VecDeque::new()), Condvar::new()));
    let producer = Arc::clone(&queue);
    let worker = thread::spawn(move || {
        let (items, ready) = &*producer;
        for i in 0..n {
            let mut q = items.lock().unwrap();
            q.push_back(i + seed);
            ready.notify_one();
        }
    });
    let (items, ready) = &*queue;
    let mut sum = 0;
    for i in 0..n {
        let mut q = items.lock().unwrap();
        while q.is_empty() {
            q = ready.wait(q).unwrap();
        }
        let value = q.pop_front().unwrap();
        drop(q);
        sum += value * (i + 1);
    }
    worker.join().unwrap();
    sum
}
