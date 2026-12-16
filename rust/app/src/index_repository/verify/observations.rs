use super::{Failure, coded, error_code};

// History is reconstructed in a private directory from an already resolved
// commit. It never uses the live capture. Join both readers before looking
// at any result. Preserve the historical error if both sides failed.
pub(super) fn read<T: Send>(
    independent_range: bool,
    history: impl FnOnce() -> Result<(), Failure>,
    current: impl FnOnce() -> Result<T, Failure> + Send,
) -> Result<T, Failure> {
    if !independent_range {
        history()?;
        return current();
    }

    std::thread::scope(|scope| {
        // Failure can contain a thread-local error. Only its public diagnostic
        // crosses the thread boundary. No observation survives the command.
        let reader = std::thread::Builder::new()
            .name("semctx-status".into())
            .spawn_scoped(scope, || {
                current().map_err(|error| (error_code(&error), error.to_string()))
            })?;
        let historical = history();
        let observed = reader.join();
        historical?;
        observed
            .map_err(|_| coded("INTERNAL_ERROR", "status reader failed"))?
            .map_err(|(code, message)| coded(code, message))
    })
}

#[cfg(test)]
mod tests {
    use super::super::{coded, error_code};
    use super::read;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    #[test]
    fn historical_tree_and_live_status_are_both_in_flight_for_an_independent_range() {
        let (ready, entered) = channel();
        let (resume, history_started) = channel();
        let status = read(
            true,
            || {
                resume.send(())?;
                entered.recv_timeout(Duration::from_secs(5))?;
                Ok(())
            },
            move || {
                ready.send(())?;
                history_started.recv_timeout(Duration::from_secs(5))?;
                Ok("observed")
            },
        );
        assert_eq!(status.unwrap(), "observed");
    }

    #[test]
    fn ordinary_checks_remain_ordered_and_stop_on_a_history_failure() {
        let failure = read::<()>(
            false,
            || Err(coded("GIT_ERROR", "history missing")),
            || panic!("a refused history must stop the sequential path"),
        )
        .unwrap_err();
        assert_eq!(error_code(&failure), "GIT_ERROR");
        assert_eq!(failure.to_string(), "history missing");
    }

    #[test]
    fn both_range_failures_are_joined_and_the_historical_error_has_priority() {
        let (done, completed) = channel();
        let failure = read::<()>(
            true,
            || Err(coded("ANALYSIS_FAILED", "base rejected")),
            || {
                done.send(())?;
                Err(coded("INVALID_TASK_INPUT", "current changed"))
            },
        )
        .unwrap_err();
        assert!(completed.try_recv().is_ok());
        assert_eq!(error_code(&failure), "ANALYSIS_FAILED");
        assert_eq!(failure.to_string(), "base rejected");
    }

    #[test]
    fn the_live_refusal_keeps_its_code_and_message_after_a_valid_history() {
        for parallel in [false, true] {
            let failure = read::<()>(
                parallel,
                || Ok(()),
                || Err(coded("INVALID_TASK_INPUT", "current changed")),
            )
            .unwrap_err();
            assert_eq!(error_code(&failure), "INVALID_TASK_INPUT");
            assert_eq!(failure.to_string(), "current changed");
        }
    }
}
