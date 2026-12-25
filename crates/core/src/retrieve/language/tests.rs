use super::*;

#[test]
fn the_function_words_are_sorted_for_the_search() {
    assert!(FUNCTION_WORDS.is_sorted_by(|a, b| a < b));
}

#[test]
fn an_indonesian_prompt_keeps_only_its_content_words() {
    let prompt = "Tolong perbaiki laporan yang dikirim ke gudang";
    assert!(is_indonesian(prompt));
    assert_eq!(content_words(prompt), "perbaiki laporan dikirim gudang");
}

#[test]
fn other_prompts_keep_the_english_rules() {
    for prompt in [
        "Fix the report that we send to the warehouse",
        "Move the di module to app/ke.py",
        "yang",
        "",
    ] {
        assert!(!is_indonesian(prompt), "{prompt}");
    }
}
