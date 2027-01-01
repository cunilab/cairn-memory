use super::*;

#[test]
fn the_real_first_text_of_an_orchestrator_is_known() {
    let real = "  You are working inside Orca, a multi-agent IDE.\nYou are a dispatched worker.\n\nYour task: fix the tests.";
    assert!(is_from_orchestrator(real));
    assert!(!is_from_orchestrator(
        "What does “You are working inside Orca, a multi-agent IDE. You are a dispatched worker.” mean?"
    ));
    assert!(!is_from_orchestrator("Fix the tests"));
    assert!(
        known()
            .iter()
            .all(|known| known.begins.chars().count() >= 30),
        "a short one fits a person"
    );
}
