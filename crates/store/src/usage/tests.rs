use super::should_mute;

#[test]
fn mute_only_three_or_more_never_used_pushes() {
    assert!(!should_mute("gotcha", 2, 0, false));
    assert!(should_mute("gotcha", 3, 0, false));
    assert!(should_mute("gotcha", 4, 0, false));
    assert!(!should_mute("gotcha", 4, 1, false));
    assert!(!should_mute("gotcha", 4, 0, true));
    assert!(!should_mute("rule", 4, 0, false));
    assert!(!should_mute("preference", 4, 0, false));
}
