//! When a series of scores counts as stalled.

use super::stagnation;

#[test]
fn progress_resets_the_clock_and_a_plateau_is_caught() {
    assert!(
        stagnation(&[0.1, 0.4, 0.4, 0.3], 2, 0.0).is_some(),
        "best of the last two (0.4) does not beat the earlier 0.4"
    );
    assert!(
        stagnation(&[0.1, 0.4, 0.4, 0.5], 2, 0.0).is_none(),
        "0.5 is better than anything before"
    );
    assert!(
        stagnation(&[0.1, 0.4, 0.45], 1, 0.1).is_some(),
        "an improvement of 0.05 is below the 0.1 asked for"
    );
    assert!(stagnation(&[0.1, 0.4, 0.55], 1, 0.1).is_none());
}

#[test]
fn too_few_scores_or_no_window_give_no_verdict() {
    assert!(stagnation(&[], 3, 0.0).is_none());
    assert!(
        stagnation(&[0.5, 0.5, 0.5], 3, 0.0).is_none(),
        "nothing to compare with yet"
    );
    assert!(
        stagnation(&[0.5, 0.5, 0.5, 0.5], 0, 0.0).is_none(),
        "window 0 turns it off"
    );
    assert!(stagnation(&[0.5, 0.5, 0.5, 0.5], 3, 0.0).is_some());
}
