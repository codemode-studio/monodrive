use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

#[cfg_attr(target_os = "linux", path = "appearance/linux.rs")]
#[cfg_attr(target_os = "macos", path = "appearance/macos.rs")]
mod imp;

pub(crate) use imp::{Watch, watch};

pub(super) struct Emitter {
    changed: Box<dyn Fn(bool) + Send + Sync>,
    last: Mutex<Option<bool>>,
    stopped: AtomicBool,
}

impl Emitter {
    pub(super) fn new(changed: impl Fn(bool) + Send + Sync + 'static) -> Self {
        Self {
            changed: Box::new(changed),
            last: Mutex::new(None),
            stopped: AtomicBool::new(false),
        }
    }

    pub(super) fn emit(&self, light: bool) {
        if self.stopped() {
            return;
        }
        {
            let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
            if *last == Some(light) {
                return;
            }
            *last = Some(light);
        }
        if !self.stopped() {
            (self.changed)(light);
        }
    }

    pub(super) fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
    }

    pub(super) fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn emitter_deduplicates_and_stops_cleanly() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let emitter = Emitter::new(move |light| sink.lock().unwrap().push(light));

        emitter.emit(true);
        emitter.emit(true);
        emitter.emit(false);
        emitter.emit(false);
        emitter.emit(true);
        emitter.stop();
        emitter.emit(false);

        assert_eq!(*seen.lock().unwrap(), vec![true, false, true]);
    }
}
