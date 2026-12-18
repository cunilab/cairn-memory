use super::*;

#[test]
fn correction_markers_are_contextual_and_skip_pastes() {
    for (prompt, correction) in [
        ("- No, use pnpm", "No, use pnpm"),
        ("* Stop doing the deploy", "Stop doing the deploy"),
        ("1. I said use pnpm", "I said use pnpm"),
        ("Jangan ubah migrasi", "Jangan ubah migrasi"),
        ("Bukan begitu, pakai pnpm", "Bukan begitu, pakai pnpm"),
        ("Salah, itu proyek lain", "Salah, itu proyek lain"),
        (
            "Sudah saya bilang pakai pnpm",
            "Sudah saya bilang pakai pnpm",
        ),
        (
            "Do not edit that file.\nI told you to preserve it.",
            "Do not edit that file.",
        ),
        (
            "Do not edit that file again.",
            "Do not edit that file again.",
        ),
    ] {
        assert_eq!(
            first_correction(prompt, &[], true).as_deref(),
            Some(correction),
            "{prompt}"
        );
    }
    for prompt in [
        "no, thanks",
        "wrongly reported",
        "salah satu opsi",
        "jangan khawatir",
        "Do not edit fixtures.\n- Do not rename snapshots.",
        "Do not edit fixtures.\n```\nI told you to stop.\n```",
        "Do not edit fixtures.\n<pasted>\nNo, wrong directory.\nDo not do that again.\n</pasted>",
        "- - No, use pnpm",
    ] {
        assert_eq!(first_correction(prompt, &[], true), None, "{prompt}");
    }
}
