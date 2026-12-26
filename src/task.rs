//! Work in a thread with its answer brought back to the window's thread, where the player lives.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};

type Done = Box<dyn FnOnce(Option<Box<dyn Any>>)>;

thread_local! {
    static WAITING: RefCell<(u64, HashMap<u64, Done>)> = RefCell::default();
}

/// Runs `work` in a thread and then `done` here with its answer; none when the work broke off.
pub fn run<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(Option<T>) + 'static) {
    let id = WAITING.with_borrow_mut(|(last, waiting)| {
        *last += 1;
        waiting.insert(*last, Box::new(move |answer| done(answer.and_then(|answer| answer.downcast::<T>().ok()).map(|answer| *answer))));
        *last
    });
    std::thread::spawn(move || {
        let answer = catch_unwind(AssertUnwindSafe(work)).ok();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(done) = WAITING.with_borrow_mut(|(_, waiting)| waiting.remove(&id)) {
                done(answer.map(|answer| Box::new(answer) as Box<dyn Any>));
            }
        });
    });
}
