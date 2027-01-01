//! A startup file is parsed before hydrating the world. The returned source
//! also seeds the editor session; neither fallback nor initialization rereads it.
pub(crate) struct Selected<T> {
    pub source: Option<T>,
    pub path: String,
    pub error: Option<String>,
}

pub(crate) fn select<T>(
    explicit: Option<&str>,
    restored: Option<&str>,
    default: &str,
    mut load: impl FnMut(&str) -> Result<T, String>,
) -> Selected<T> {
    let path = match explicit {
        Some(s) if !s.trim().is_empty() => s,
        Some(_) => default,
        None => restored.unwrap_or(default),
    };
    match load(path) {
        Ok(source) => Selected {
            source: Some(source),
            path: path.into(),
            error: None,
        },
        Err(reason) => {
            let mut error = format!("{path}: {reason}");
            if explicit.is_none() && path != default {
                match load(default) {
                    Ok(source) => {
                        return Selected {
                            source: Some(source),
                            path: default.into(),
                            error: Some(error),
                        }
                    }
                    Err(reason) => error.push_str(&format!("\n{default}: {reason}")),
                }
            }
            Selected {
                source: None,
                path: String::new(),
                error: Some(error),
            }
        }
    }
}

/// A dropped render worker must always resolve startup. Unwinding and early
/// ordinary return share the failure path; successful presentation disarms it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FirstFrameOutcome {
    Presented,
    StatusUnknown,
    Failed,
}

pub(crate) struct FirstFrameSignal(Option<Box<dyn FnOnce(FirstFrameOutcome) + Send>>);

impl FirstFrameSignal {
    pub(crate) fn new(notify: Option<Box<dyn FnOnce(FirstFrameOutcome) + Send>>) -> Self {
        Self(notify)
    }
    pub(crate) fn pending(&self) -> bool {
        self.0.is_some()
    }

    pub(crate) fn presented(&mut self, verified: bool) {
        if let Some(notify) = self.0.take() {
            notify(if verified {
                FirstFrameOutcome::Presented
            } else {
                FirstFrameOutcome::StatusUnknown
            });
        }
    }
}

impl Drop for FirstFrameSignal {
    fn drop(&mut self) {
        if let Some(notify) = self.0.take() {
            notify(FirstFrameOutcome::Failed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn valid_restored_scene_is_the_only_read() {
        let mut reads = vec![];
        let r = select(None, Some("terrain"), "demo", |path| {
            reads.push(path.to_owned());
            Ok(path.to_owned())
        });
        assert_eq!(reads, ["terrain"]);
        assert_eq!(r.path, "terrain");
        assert!(r.error.is_none());
        assert_eq!(r.source.unwrap(), "terrain");
    }
    #[test]
    fn bad_last_keeps_error_and_uses_demo_without_reloading() {
        let mut reads = vec![];
        let r = select(None, Some("bad"), "demo", |p| {
            reads.push(p.to_owned());
            if p == "bad" {
                Err("broken".into())
            } else {
                Ok(7)
            }
        });
        assert_eq!(reads, ["bad", "demo"]);
        assert_eq!(r.path, "demo");
        assert_eq!(r.source, Some(7));
        assert!(r.error.unwrap().contains("bad: broken"));
    }
    #[test]
    fn explicit_failure_uses_safe_empty_save_path() {
        let r = select::<()>(Some("override"), Some("last"), "demo", |p| {
            assert_eq!(p, "override");
            Err("broken".into())
        });
        assert_eq!(r.path, "");
        assert!(r.source.is_none());
        assert!(r.error.is_some());
    }
    #[test]
    fn last_equals_default_is_never_parsed_twice_even_on_failure() {
        let mut n = 0;
        let r = select::<()>(None, Some("demo"), "demo", |_| {
            n += 1;
            Err("broken".into())
        });
        assert_eq!(n, 1);
        assert!(r.source.is_none());
    }
    #[test]
    fn empty_override_preserves_default_and_suppresses_last() {
        let r = select(Some(" "), Some("last"), "demo", |p| Ok(p.to_owned()));
        assert_eq!(r.source.as_deref(), Some("demo"));
    }
    #[test]
    fn first_frame_signal_present_is_terminal() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut signal =
            FirstFrameSignal::new(Some(Box::new(move |presented| tx.send(presented).unwrap())));
        signal.presented(true);
        signal.presented(true);
        drop(signal);
        assert_eq!(rx.recv().unwrap(), FirstFrameOutcome::Presented);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn first_frame_signal_reports_early_exit() {
        let (tx, rx) = std::sync::mpsc::channel();
        drop(FirstFrameSignal::new(Some(Box::new(move |presented| {
            tx.send(presented).unwrap()
        }))));
        assert_eq!(rx.recv().unwrap(), FirstFrameOutcome::Failed);
    }

    #[test]
    fn first_frame_signal_reports_worker_panic() {
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let _signal =
                FirstFrameSignal::new(Some(Box::new(move |presented| tx.send(presented).unwrap())));
            panic!("startup panic injection");
        });
        assert!(worker.join().is_err());
        assert_eq!(rx.recv().unwrap(), FirstFrameOutcome::Failed);
    }
    #[test]
    fn first_frame_signal_unknown_status_is_not_verified_success() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut signal =
            FirstFrameSignal::new(Some(Box::new(move |outcome| tx.send(outcome).unwrap())));
        assert!(signal.pending());
        signal.presented(false);
        assert!(!signal.pending());
        assert_eq!(rx.recv().unwrap(), FirstFrameOutcome::StatusUnknown);
    }
}
