//! What whoever runs a program lets it take. A program cannot set its own, so
//! this is not part of the language: `run` and `test` take flags, and a built
//! program reads the environment.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// The variable that limits memory.
pub const MEMORY_VARIABLE: &str = "LUNITTE_MAX_MEMORY";
/// The variable that limits time.
pub const TIME_VARIABLE: &str = "LUNITTE_TIMEOUT";

/// What is said when memory runs out.
pub const MEMORY_EXCEEDED: &str = "memory limit exceeded";
/// What is said when time runs out.
pub const TIME_EXCEEDED: &str = "time limit exceeded";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
/// The limits whoever runs a program puts on it.
pub struct Limits {
    /// Bytes the values of the program may take.
    pub memory: Option<u64>,
    /// How long it may run.
    pub time: Option<Duration>,
}

static MEMORY: AtomicU64 = AtomicU64::new(u64::MAX);
static DEADLINE: Mutex<Option<Instant>> = Mutex::new(None);

impl Limits {
    /// Reads what each limit was given as, if it was.
    pub fn parse(memory: Option<&str>, time: Option<&str>) -> Result<Self, String> {
        let memory = memory
            .map(|text| {
                let (digits, unit) = match text.as_bytes().last() {
                    Some(b'K' | b'k') => (&text[..text.len() - 1], 1 << 10),
                    Some(b'M' | b'm') => (&text[..text.len() - 1], 1 << 20),
                    Some(b'G' | b'g') => (&text[..text.len() - 1], 1 << 30),
                    _ => (text, 1),
                };
                digits
                    .parse::<u64>()
                    .ok()
                    .and_then(|n| n.checked_mul(unit))
                    .ok_or(format!(
                        "`{text}` is not an amount of memory, as in 512K, 64M or 2G"
                    ))
            })
            .transpose()?;
        let time = time
            .map(|text| {
                text.parse::<f64>()
                    .ok()
                    .and_then(|s| Duration::try_from_secs_f64(s).ok())
                    .ok_or(format!("`{text}` is not a number of seconds"))
            })
            .transpose()?;
        Ok(Self { memory, time })
    }

    /// Starts the clock. It holds for what runs from here on.
    pub fn apply(self) {
        MEMORY.store(self.memory.unwrap_or(u64::MAX), Ordering::Relaxed);
        if let Ok(mut deadline) = DEADLINE.lock() {
            *deadline = self.time.and_then(|t| Instant::now().checked_add(t));
        }
    }
}

/// Words the heap may hold.
pub(crate) fn words() -> usize {
    usize::try_from(MEMORY.load(Ordering::Relaxed) / 8).unwrap_or(usize::MAX)
}

pub(crate) fn deadline() -> Option<Instant> {
    DEADLINE.lock().ok().and_then(|d| *d)
}

#[cfg(test)]
mod tests {
    use super::Limits;
    use std::time::Duration;

    #[test]
    fn reads_amounts() {
        let read = Limits::parse(Some("64M"), Some("0.5"));
        let wanted = Limits {
            memory: Some(64 << 20),
            time: Some(Duration::from_millis(500)),
        };
        assert_eq!(read, Ok(wanted));
        for bad in ["", "M", "-1", "1T", "99999999999999999999G"] {
            assert!(Limits::parse(Some(bad), None).is_err(), "{bad}");
        }
        for bad in ["", "-1", "inf", "soon"] {
            assert!(Limits::parse(None, Some(bad)).is_err(), "{bad}");
        }
    }
}
