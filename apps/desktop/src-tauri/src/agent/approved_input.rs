//! Admission of an approval edit is independent of execution-mode policy.
//! Hook callbacks can be stateful; without a pure recheck contract, never
//! rerun them or let an edited payload bypass their original evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApprovedInputRefusal {
    Stopped,
    FreshHookCheckRequired,
}

pub(crate) fn check_approved_input(
    edited: bool,
    hooks_present: bool,
    stopped: bool,
) -> Result<(), ApprovedInputRefusal> {
    if stopped {
        return Err(ApprovedInputRefusal::Stopped);
    }
    if edited && hooks_present {
        return Err(ApprovedInputRefusal::FreshHookCheckRequired);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_combinations_preserve_stop_and_hook_boundaries() {
        for stopped in [false, true] {
            for edited in [false, true] {
                for hooks in [false, true] {
                    let result = check_approved_input(edited, hooks, stopped);
                    let expected = if stopped {
                        Err(ApprovedInputRefusal::Stopped)
                    } else if edited && hooks {
                        Err(ApprovedInputRefusal::FreshHookCheckRequired)
                    } else {
                        Ok(())
                    };
                    assert_eq!(result, expected);
                }
            }
        }
    }
    #[test]
    fn approved_edit_never_replays_a_stateful_hook_or_reaches_recording_executor() {
        let mut hook_calls = 1; // the original PreToolUse check already happened
        let mut executions = 0;
        if check_approved_input(true, true, false).is_ok() {
            executions += 1;
            hook_calls += 1;
        }
        assert_eq!(executions, 0);
        assert_eq!(hook_calls, 1);
    }
}
